// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import test from "node:test";

import { Mirror2 } from "./kernel-browser-mirror2.mjs";
import { MirrorFrames, rebaseRecord } from "./kernel-browser-mirror2-frames.mjs";

test("MirrorFrames.owners does not starve a tab's OOPIF behind 65+ OOPIFs from another tab and skips known foreign-tab targets", async () => {
  const probed = [];
  const otherTabTargets = Array.from({ length: 70 }, (_, i) => ({
    targetId: `other-oopif-${i}`,
    type: "iframe",
    url: `https://ads.example/slot-${i}`,
  }));
  const ownTarget = { targetId: "own-oopif", type: "iframe", url: "https://checkout.example/pay" };
  const targetsByFrame = new Map(otherTabTargets.map((t) => [t.targetId, "tab-1"]));
  targetsByFrame.set(ownTarget.targetId, "tab-2");

  const frames = new MirrorFrames({
    host: {
      browser: {
        targetsBySession: new Map([["sess-2", "tab-2"]]),
        targetsByFrame,
      },
    },
  });
  const world = {
    sessionId: "sess-2",
    contextId: 9,
    frame: { id: "tab-2" },
    ref: "obs",
    connection: {
      async send(method, params) {
        if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "tab-2" }, childFrames: [] } };
        if (method === "Target.getTargets") return { targetInfos: [...otherTabTargets, ownTarget] };
        if (method === "DOM.getFrameOwner") {
          probed.push(params.frameId);
          if (params.frameId !== "own-oopif") throw new Error("Not found");
          return { backendNodeId: 101 };
        }
        if (method === "DOM.resolveNode") return { object: { objectId: "obj-101" } };
        if (method === "Runtime.callFunctionOn") return { result: { value: "n42" } };
        if (method === "Runtime.releaseObject") return {};
        throw new Error(`unexpected ${method}`);
      },
    },
  };

  const owners = await frames.owners(world);
  assert.deepEqual([...owners.keys()], ["n42"]);
  assert.equal(owners.get("n42")?.id, "own-oopif");
  assert.deepEqual(probed, ["own-oopif"], "other-tab OOPIFs must be skipped without probing");
});

test("MirrorFrames.owners finds own OOPIF even without targetsByFrame hints and releases objectId when callFunctionOn throws", async () => {
  const released = [];
  const otherTabTargets = Array.from({ length: 70 }, (_, i) => ({
    targetId: `untracked-other-${i}`,
    type: "iframe",
    url: `https://ads.example/u-${i}`,
  }));
  const ownTarget = { targetId: "own-oopif", type: "iframe", url: "https://embed.example/v" };
  const brokenTarget = { targetId: "broken-frame", type: "iframe", url: "https://broken.example/" };

  const frames = new MirrorFrames({});
  const world = {
    sessionId: "sess-2",
    contextId: 9,
    frame: { id: "tab-2" },
    ref: "obs",
    connection: {
      async send(method, params) {
        if (method === "Page.getFrameTree") {
          return {
            frameTree: {
              frame: { id: "tab-2" },
              childFrames: [{ frame: { id: "broken-frame", url: "https://broken.example/" } }],
            },
          };
        }
        if (method === "Target.getTargets") {
          // Includes duplicate of broken-frame to verify deduplication.
          return { targetInfos: [brokenTarget, ...otherTabTargets, ownTarget] };
        }
        if (method === "DOM.getFrameOwner") {
          if (params.frameId === "broken-frame") return { backendNodeId: 201 };
          if (params.frameId === "own-oopif") return { backendNodeId: 202 };
          throw new Error("Not found");
        }
        if (method === "DOM.resolveNode") return { object: { objectId: `obj-${params.backendNodeId}` } };
        if (method === "Runtime.callFunctionOn") {
          if (params.objectId === "obj-201") throw new Error("timeout");
          return { result: { value: "n77" } };
        }
        if (method === "Runtime.releaseObject") {
          released.push(params.objectId);
          return {};
        }
        throw new Error(`unexpected ${method}`);
      },
    },
  };

  const owners = await frames.owners(world);
  assert.deepEqual([...owners.keys()], ["n77"]);
  assert.equal(owners.get("n77")?.id, "own-oopif");
  assert.deepEqual(released, ["obj-201", "obj-202"], "both thrown and succeeded remote objects must be released");
});

test("rebaseRecord does not partially corrupt 7-digit mr:r tokens in CSS", () => {
  const rec = rebaseRecord(
    { id: "n5", parent: "n1", kind: "element", tag: "style", css: 'a{background:url("mr:r42"),url("mr:r1234567")}' },
    2,
  );
  assert.equal(rec.css, 'a{background:url("mr:r2000042"),url("mr:r1234567")}');
});

test("Row 2961 (c): MirrorFrames.opaqueBoxes skips off-screen attached frames and clips child boxes to top-level viewport", async () => {
  const evaluated = [];
  const rects = {
    n10: [0, 100, 800, 500],     // on-screen
    n20: [0, 2500, 800, 500],    // far off-screen below
  };
  const mirror = {
    host: { pageSize: () => ({ width: 1280, height: 800 }) },
    async evaluate(world, expr) {
      evaluated.push({ ref: world.ref, id: world.frame?.id ?? "top", expr });
      if (expr.includes(".frameRects(")) return rects;
      if (expr.includes(".frameOrigin(")) {
        if (expr.includes('"n10"')) return [0, 100, 1, 1];
        if (expr.includes('"n20"')) return [0, 2500, 1, 1];
      }
      if (expr.includes(".opaqueBoxes()") && world.frame?.id === "f-visible") {
        return [
          { id: "n5", box: [10, 20, 400, 200], video: true },     // placed y=120..320 (visible)
          { id: "n6", box: [10, 900, 400, 200], video: true },    // placed y=1000..1200 (off-screen!)
        ];
      }
      if (expr.includes(".opaqueBoxes()") && world.frame?.id === "f-offscreen") {
        return [{ id: "n7", box: [0, 0, 800, 500], video: true }];
      }
      return [];
    },
  };
  const frames = new MirrorFrames(mirror);
  const entryVisible = { slot: 1, owner: "n10", hostSlot: 0, child: { ref: "m", frame: { id: "f-visible" } } };
  const entryOffscreen = { slot: 2, owner: "n20", hostSlot: 0, child: { ref: "m", frame: { id: "f-offscreen" } } };
  const stream = {
    tab_id: "t1",
    frames: new Map([["n10", entryVisible], ["n20", entryOffscreen]]),
    frameSlots: new Map([[1, entryVisible], [2, entryOffscreen]]),
  };
  const boxes = await frames.opaqueBoxes(stream, { ref: "m" }, { width: 1280, height: 800 });
  assert.deepEqual(boxes.map(b => b.id), ["n1000000005"], "only the visible child box inside the visible frame is returned");
  assert.equal(evaluated.some(e => e.id === "f-offscreen"), false, "off-screen attached frame must never be evaluated by opaqueBoxes");
});

test("Row 2961 (b): MirrorFrames prioritizes near-viewport frames, evicts far off-screen frames on scroll with directional look-ahead, and never reloads Chrome iframes", async () => {
  const viewport = { width: 1280, height: 800 };
  let scrollY = 0;
  // 20 vertical cross-origin iframes spaced 400px apart (y = 0, 400, ..., 7600).
  const frameDefs = Array.from({ length: 20 }, (_, i) => ({
    owner: `n${10 + i}`,
    frameId: `f-${i}`,
    pageY: i * 400,
  }));
  const dropped = [];
  const retiredSlots = [];
  const mountedFrames = [];
  const mirror = {
    host: { pageSize: () => viewport },
    regions: { retireSlot: (_stream, slot) => retiredSlots.push(slot) },
    parentWorld: stream => stream.world,
    async evaluate(world, expr) {
      if (expr.includes(".frameRects(")) {
        return Object.fromEntries(frameDefs.map(d => [d.owner, [0, d.pageY - scrollY, 800, 350]]));
      }
      if (expr.includes(".snapshot(")) {
        return {
          nodes: [{ id: "n1", parent: null, kind: "document" }, { id: "n2", parent: "n1", kind: "tile", tag: "video", size: [800, 350] }],
          ops: [], sheets: [], resources: [], scroll: [0, 0], focused: null, selection: null, opaque_count: 1,
        };
      }
      return {};
    },
    async protectTargets() {},
    async markClosedHosts() {},
    async watchCss() {},
    viewerDensity: () => 1,
    opaque() {},
  };
  const frames = new MirrorFrames(mirror);
  frames.owners = async () => new Map(frameDefs.map(d => [d.owner, { id: d.frameId, url: `https://video.example/${d.frameId}` }]));
  frames.world = async (_host, frame) => {
    mountedFrames.push(frame.id);
    return {
      ref: "m",
      frame,
      sessionId: `sess-${frame.id}`,
      contextId: 1,
      connection: {
        send: async (method, params) => {
          if (method === "Runtime.evaluate" && params?.expression?.includes(".drop?.(")) dropped.push(frame.id);
          return { result: { value: true } };
        },
      },
    };
  };
  frames.loaderId = async child => `loader-${child.frame.id}`;

  const world = { ref: "m", sessionId: "main", contextId: 1 };
  const stream = {
    id: "s1",
    tab_id: "t1",
    world,
    frames: new Map(),
    frameSlots: new Map(),
    frameSlot: 0,
    deferredFrames: new Map(),
    scrollDirY: 1,
    regionRecords: new Map(frameDefs.map(d => [d.owner, { parent: "n1", kind: "frame", foreign: false, children: new Set() }])),
  };

  // 1. At y = 0: first 16 closest frames (f-0..f-15) mount; f-16..f-19 are capacity-deferred (NOT turned opaque).
  const initial = await frames.attach(world, stream, frameDefs.map(d => d.owner), {}, { tab_id: "t1" });
  assert.equal(stream.frames.size, 16, "caps live attached frames at MAX_FRAMES = 16");
  assert.equal(initial.opaque.length, 0, "capacity-deferred frames stay kind:frame instead of becoming opaque tiles");
  assert.deepEqual([...stream.deferredFrames.keys()], ["n26", "n27", "n28", "n29"], "far bottom frames 16..19 are deferred");

  // 2. Scroll down to y = 5200 (viewport 5200..6000; downward look-ahead reaches 6000..7600, BEFORE f-16..f-19 are seen!).
  scrollY = 5200;
  stream.scrollDirY = 1;
  const down = await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(stream.frames.size, 16, "stays within MAX_FRAMES after downward rebalance");
  for (const owner of ["n26", "n27", "n28", "n29"]) {
    assert.equal(stream.frames.has(owner), true, `approaching frame ${owner} must be attached BEFORE entering viewport`);
  }
  assert.equal(stream.frames.has("n10"), false, "far-above frame n10 was evicted");
  assert.equal(stream.deferredFrames.has("n10"), true, "evicted frame n10 moves to deferredFrames for return scroll");
  assert.ok(down.ops.some(op => op.op === "children" && op.id === "n10" && op.children.length === 0 && op.nodes.length === 0), "eviction clears viewer child tree");
  assert.ok(down.ops.some(op => op.op === "children" && op.id === "n26" && op.nodes.length > 0), "newly mounted frame hydrates viewer iframe");
  assert.ok(dropped.includes("f-0"), "evicted frame disposes only its isolated-world observer");
  assert.ok(retiredSlots.length >= 4, "evicted frame slots retire their region leases");

  // 3. Scroll back UP to y = 2200 (viewport 2200..3000; upward look-ahead reaches 600..2200, BEFORE f-0..f-3 re-enter!).
  scrollY = 1600;
  stream.scrollDirY = -1;
  const up = await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(stream.frames.size, 16, "stays within MAX_FRAMES after upward rebalance");
  assert.equal(stream.frames.has("n10"), true, "top frame n10 re-attached ahead of upward scroll before entering viewport");
  assert.equal(stream.frames.has("n29"), false, "far-below frame n29 evicted on upward scroll");
  assert.ok(up.ops.some(op => op.op === "children" && op.id === "n10" && op.nodes.length > 0), "re-attached top frame hydrates cleanly");
});

test("Row 2961 review P2 (1): nextSlot stays monotonic up to 999 without reusing evicted slots and defers at cap", async () => {
  const rects = { n10: [0, 0, 600, 400], n11: [0, 500, 600, 400] };
  const mirror = {
    host: { pageSize: () => ({ width: 1280, height: 800 }) },
    parentWorld: stream => stream.world,
    evaluate: async (_w, expr) => (expr.includes(".frameRects(") ? rects : {}),
    opaque() {},
  };
  const frames = new MirrorFrames(mirror);
  frames.owners = async () => new Map([["n10", { id: "f-10" }], ["n11", { id: "f-11" }]]);
  frames.mount = async (_h, _hs, stream, owner) => {
    const slot = frames.nextSlot(stream);
    if (!slot) throw new Error("MP-11: frame slot budget exhausted");
    const entry = { slot, owner, hostSlot: 0, depth: 1, child: { frame: { id: owner } } };
    stream.frames.set(owner, entry);
    stream.frameSlots.set(slot, entry);
    stream.deferredFrames?.delete(owner);
    return { records: [{ id: `n${slot * 1e9 + 1}`, parent: owner, kind: "document" }], ops: [], sheetOps: [], resources: [] };
  };

  // Starting at frameSlot = 900 with slot 1 previously evicted (not in frameSlots): must allocate 901, NEVER reuse 1.
  const stream = {
    id: "s-slot",
    tab_id: "t1",
    world: { ref: "m" },
    frames: new Map(),
    frameSlots: new Map(),
    frameSlot: 900,
    deferredFrames: new Map([["n10", { hostSlot: 0, depth: 1 }]]),
    regionRecords: new Map([["n10", { parent: "n1", kind: "frame", foreign: false, children: new Set() }]]),
  };
  const res = await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(stream.frames.get("n10")?.slot, 901, "must allocate monotonic slot 901 instead of reusing evicted slot 1");
  assert.equal(res.ops.length, 1);

  // At hard cap 999: rebalance must stop mounting/evicting and wait for reset without throwing or reusing slot 1.
  const existing = { slot: 999, owner: "n10", hostSlot: 0, depth: 1, child: { frame: { id: "f-10" } } };
  const streamCap = {
    id: "s-cap",
    tab_id: "t1",
    world: { ref: "m" },
    frames: new Map([["n10", existing]]),
    frameSlots: new Map([[999, existing]]),
    frameSlot: 999,
    deferredFrames: new Map([["n11", { hostSlot: 0, depth: 1 }]]),
    regionRecords: new Map([
      ["n10", { parent: "n1", kind: "frame", foreign: false, children: new Set() }],
      ["n11", { parent: "n1", kind: "frame", foreign: false, children: new Set() }],
    ]),
  };
  const atCap = await frames.rebalance(streamCap, {}, { tab_id: "t1" });
  assert.equal(atCap.ops.length, 0, "at slot cap 999 rebalance must not evict or reuse earlier slots");
  assert.equal(streamCap.frames.has("n10"), true, "existing mounted frame stays intact until reset");
  assert.equal(streamCap.deferredFrames.has("n11"), true, "n11 stays deferred until next packet resets");
});

test("Row 2961 review P2 (2): failed rebalance mount removes broken owner from deferredFrames and forget() marks scrollRebalancePending once", async () => {
  let mountCalls = 0;
  const mirror = {
    host: { pageSize: () => ({ width: 1280, height: 800 }) },
    parentWorld: stream => stream.world,
    evaluate: async (_w, expr) => (expr.includes(".frameRects(") ? { n10: [0, 0, 600, 400] } : {}),
  };
  const frames = new MirrorFrames(mirror);
  frames.owners = async () => new Map([["n10", { id: "f-broken" }]]);
  frames.mount = async () => { mountCalls++; throw new Error("MP-11: frame observer unavailable"); };

  const stream = {
    id: "s-err",
    tab_id: "t1",
    world: { ref: "m" },
    frames: new Map(),
    frameSlots: new Map(),
    frameSlot: 0,
    scrollRebalancePending: false,
    deferredFrames: new Map([["n10", { hostSlot: 0, depth: 1 }]]),
    regionRecords: new Map([["n10", { parent: "n1", kind: "frame", foreign: false, children: new Set() }]]),
  };
  await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(mountCalls, 1);
  assert.equal(stream.deferredFrames.has("n10"), false, "non-css_incomplete mount failure must drop n10 from deferredFrames so later drains do not retry forever");

  // Second rebalance does nothing because broken owner was dropped.
  await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(mountCalls, 1, "broken frame must not be retried on subsequent rebalance calls");

  // Non-eviction forget() when deferredFrames is non-empty sets scrollRebalancePending once so freed slot gets filled without per-drain polling.
  const entry = { slot: 2, owner: "n20", hostSlot: 0, depth: 1, child: { frame: { id: "f-20" } } };
  stream.frames.set("n20", entry);
  stream.frameSlots.set(2, entry);
  stream.deferredFrames.set("n21", { hostSlot: 0, depth: 1 });
  stream.scrollRebalancePending = false;
  frames.forget(stream, entry);
  assert.equal(stream.scrollRebalancePending, true, "detaching an attached frame with deferredFrames waiting arms one rebalance pass");
});

test("row 2963: MirrorFrames.owners and drain run child frames concurrently instead of serially", async () => {
  let ownersInFlight = 0, maxOwnersInFlight = 0;
  let drainInFlight = 0, maxDrainInFlight = 0;
  const childFrames = Array.from({ length: 4 }, (_, i) => ({ id: `f${i + 1}`, url: `https://ad${i + 1}.example/` }));
  const connection = {
    async send(method, params = {}) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "top", loaderId: "L0" }, childFrames: childFrames.map(f => ({ frame: { ...f, loaderId: `L-${f.id}` } })) } };
      if (method === "Target.getTargets") return { targetInfos: [] };
      if (method === "DOM.getFrameOwner") {
        ownersInFlight++; maxOwnersInFlight = Math.max(maxOwnersInFlight, ownersInFlight);
        await new Promise(r => setTimeout(r, 20));
        ownersInFlight--;
        return { backendNodeId: Number(params.frameId.slice(1)) };
      }
      if (method === "DOM.resolveNode") return { object: { objectId: `o${params.backendNodeId}` } };
      if (method === "Runtime.callFunctionOn") return { result: { value: `n${params.objectId.slice(1)}` } };
      if (method === "Runtime.releaseObject") return {};
      throw new Error(`unexpected ${method}`);
    },
  };
  const world = { connection, sessionId: "s", contextId: 1, frame: { id: "top" }, ref: "obs" };
  const mirror = {
    host: { browser: {} },
    evaluate: async (_child, expr) => {
      if (expr.includes(".drain(")) {
        drainInFlight++; maxDrainInFlight = Math.max(maxDrainInFlight, drainInFlight);
        await new Promise(r => setTimeout(r, 20));
        drainInFlight--;
        return { ops: [], changed: [], resources: [], sheets: [], focused: null, focus_visible: false, selection: null, scroll: [0, 0], fragment: null, media_playing: false };
      }
      return null;
    },
    parentWorld: () => world,
  };
  const frames = new MirrorFrames(mirror);
  const owners = await frames.owners(world);
  assert.equal(owners.size, 4);
  assert.ok(maxOwnersInFlight >= 2, `expected owners() to resolve candidates concurrently, maxInFlight=${maxOwnersInFlight}`);

  const stream = { frames: new Map(), frameSlots: new Map() };
  for (let i = 0; i < 4; i++) {
    const entry = { slot: i + 1, owner: `n${i + 1}`, child: { connection, sessionId: "s", frame: childFrames[i], ref: "obs" }, loaderId: `L-f${i + 1}`, hostSlot: 0, depth: 1, documentId: `n${(i + 1) * 1e9 + 1}`, scroll: "[0,0]", fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    stream.frames.set(entry.owner, entry);
    stream.frameSlots.set(entry.slot, entry);
  }
  await frames.drain(stream, { id: "p1" }, { tab_id: "t1" }, false);
  assert.ok(maxDrainInFlight >= 2, `expected drain() to drain attached frames concurrently, maxInFlight=${maxDrainInFlight}`);
});

test("row 2963: MirrorFrames.drain drains level-by-level so a navigated parent forgets its nested child before depth 2 runs", async () => {
  let childDrained = false;
  let childMounted = false;
  const parentFrame = { id: "f-parent", url: "https://parent.example/" };
  const childFrame = { id: "f-child", url: "https://child.example/" };
  const connection = {
    async send(method, params) {
      if (method === "Page.getFrameTree") {
        // Parent navigated to a new loaderId (forcing forget(parent) -> forget(child)).
        return { frameTree: { frame: { id: "f-parent", loaderId: "L-parent-NEW" }, childFrames: [{ frame: { id: "f-child", loaderId: "L-child-NEW" } }] } };
      }
      if (method === "Target.getTargets") return { targetInfos: [] };
      if (method === "DOM.getFrameOwner") return { backendNodeId: params.frameId === "f-parent" ? 1 : 2 };
      if (method === "DOM.resolveNode") return { object: { objectId: `o-${params.backendNodeId}` } };
      if (method === "Runtime.callFunctionOn") return { result: { value: params.objectId === "o-1" ? "n10" : "n20" } };
      if (method === "Runtime.releaseObject") return {};
      return {};
    },
  };
  const topWorld = { connection, sessionId: "s", frame: { id: "top" }, ref: "obs" };
  const frames = new MirrorFrames({
    host: { browser: {} },
    evaluate: async (w, expr) => {
      if (w.frame.id === "f-child" && expr.includes(".drain(")) {
        childDrained = true;
        return { ops: [{ op: "text", id: "n2", text: "stale-child" }], changed: [], resources: [], sheets: [], focused: null, focus_visible: false, selection: null, scroll: [0, 0], fragment: null, media_playing: false };
      }
      return { ops: [], changed: [], resources: [], sheets: [], focused: null, focus_visible: false, selection: null, scroll: [0, 0], fragment: null, media_playing: false };
    },
    parentWorld: () => topWorld,
  });
  frames.mount = async (_host, _hostSlot, _stream, owner, frame) => {
    if (frame.id === "f-child") childMounted = true;
    return { records: [{ id: "n3000000001", parent: owner, kind: "document" }], ops: [], sheetOps: [], resources: [] };
  };
  const parentEntry = { slot: 1, owner: "n10", child: { connection, sessionId: "s", frame: parentFrame, ref: "obs" }, loaderId: "L-parent-OLD", hostSlot: 0, depth: 1, documentId: "n1000000001", scroll: "[0,0]", fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
  const childEntry = { slot: 2, owner: "n1000000020", child: { connection, sessionId: "s", frame: childFrame, ref: "obs" }, loaderId: "L-child-OLD", hostSlot: 1, depth: 2, documentId: "n2000000001", scroll: "[0,0]", fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
  const stream = {
    frameSlot: 2,
    frames: new Map([[parentEntry.owner, parentEntry], [childEntry.owner, childEntry]]),
    frameSlots: new Map([[1, parentEntry], [2, childEntry]]),
  };
  const res = await frames.drain(stream, { id: "p1" }, { tab_id: "t1" }, false);
  assert.equal(childDrained, false, "forgotten depth-2 child must never drain after its depth-1 parent navigated");
  assert.equal(childMounted, false, "forgotten depth-2 child must never remount after its depth-1 parent navigated");
  assert.equal(stream.frames.has(childEntry.owner), false, "depth-2 child remains removed from stream.frames");
  assert.equal(res.ops.some(op => op.text === "stale-child"), false, "no stale depth-2 child ops may leak");
});

test("join 2961+3058+2963: MirrorFrames.opaqueBoxes queries frames in parallel, preserves exact z-order, waits for host clip, and isolates per-frame errors", async () => {
  const viewport = { width: 1280, height: 800 };
  const rects = {
    n10: [0, 50, 600, 400],      // visible top host 1 (slow)
    n20: [620, 50, 600, 400],    // visible top host 2 (throws)
    n30: [0, 470, 600, 300],     // visible top host 3 (fast)
    n40: [0, 2000, 600, 400],    // off-screen host 4 (nested child must be skipped)
  };
  let inFlight = 0, maxInFlight = 0;
  let host1Done = false;
  let nestedSawHost1Done = false;
  let offscreenNestedEvaluated = false;
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const frames = new MirrorFrames({
    host: { pageSize: () => viewport },
    evaluate: async (world, expr) => {
      if (expr.includes(".frameRects(")) return rects;
      if (expr.includes(".frameOrigin(")) {
        if (expr.includes('"n10"')) { await delay(35); return [0, 50, 1, 1]; }
        if (expr.includes('"n20"')) return [620, 50, 1, 1];
        if (expr.includes('"n30"')) return [0, 470, 1, 1];
        if (expr.includes('"n15"')) return [10, 10, 1, 1];
        if (expr.includes('"n45"')) return [10, 10, 1, 1];
        return [0, 0, 1, 1];
      }
      if (expr.includes(".opaqueBoxes()")) {
        inFlight++;
        maxInFlight = Math.max(maxInFlight, inFlight);
        try {
          if (world.frame.id === "f1") {
            await delay(40);
            host1Done = true;
            return [{ id: "n5", box: [0, 0, 200, 100] }];
          }
          if (world.frame.id === "f2") {
            await delay(5);
            throw new Error("child world vanished");
          }
          if (world.frame.id === "f3") {
            await delay(5);
            return [{ id: "n7", box: [0, 0, 200, 100] }];
          }
          if (world.frame.id === "f1-nested") {
            nestedSawHost1Done = host1Done;
            // box at y=10..110 (inside host1 clip y=50..450 -> visible) and y=500..600 (outside host1 clip -> clipped)
            return [
              { id: "n8", box: [0, 10, 100, 100] },
              { id: "n9", box: [0, 500, 100, 100] },
            ];
          }
          if (world.frame.id === "f4-nested") {
            offscreenNestedEvaluated = true;
            return [{ id: "n6", box: [0, 0, 100, 100] }];
          }
        } finally {
          inFlight--;
        }
      }
      return [];
    },
  });
  const e1 = { slot: 1, owner: "n10", hostSlot: 0, depth: 1, child: { ref: "c1", frame: { id: "f1" } } };
  const e2 = { slot: 2, owner: "n20", hostSlot: 0, depth: 1, child: { ref: "c2", frame: { id: "f2" } } };
  const e3 = { slot: 3, owner: "n30", hostSlot: 0, depth: 1, child: { ref: "c3", frame: { id: "f3" } } };
  const e1Nested = { slot: 4, owner: "n1000000015", hostSlot: 1, depth: 2, child: { ref: "c4", frame: { id: "f1-nested" } } };
  const e4 = { slot: 5, owner: "n40", hostSlot: 0, depth: 1, child: { ref: "c5", frame: { id: "f4" } } };
  const e4Nested = { slot: 6, owner: "n5000000045", hostSlot: 5, depth: 2, child: { ref: "c6", frame: { id: "f4-nested" } } };
  const stream = {
    tab_id: "t1",
    frames: new Map([
      [e1.owner, e1],
      [e2.owner, e2],
      [e3.owner, e3],
      [e1Nested.owner, e1Nested],
      [e4.owner, e4],
      [e4Nested.owner, e4Nested],
    ]),
    frameSlots: new Map([[1, e1], [2, e2], [3, e3], [4, e1Nested], [5, e4], [6, e4Nested]]),
  };
  const boxes = await frames.opaqueBoxes(stream, { ref: "m" }, viewport);
  assert.ok(maxInFlight >= 2, `visible top-level frames must run concurrently (maxInFlight=${maxInFlight})`);
  assert.equal(nestedSawHost1Done, true, "nested child must wait for its depth-1 host level before running");
  assert.equal(offscreenNestedEvaluated, false, "nested child of off-screen host must be skipped");
  assert.deepEqual(
    boxes.map(b => b.id),
    ["n1000000005", "n3000000007", "n4000000008"],
    "opaqueBoxes must keep exact stream.frames z-order even when faster frames finish first and a sibling throws",
  );
});

test("join 2961+2963: MirrorFrames.rebalance never sets morePending when no runnable frame makes progress", async () => {
  const viewport = { width: 1280, height: 800 };
  const frames = new MirrorFrames({
    host: { pageSize: () => viewport },
    evaluate: async (_w, expr) => expr.includes(".frameRects(") ? { n10: [0, 900, 400, 300], n11: [0, 1000, 400, 300] } : null,
    opaque: () => {},
    regions: { retireSlot: () => {} },
  });
  frames.owners = async () => new Map();
  const stream = {
    tab_id: "t1",
    world: { ref: "m" },
    frameSlot: 999, // exhausted monotonic slot budget -> runnable is empty
    scrollDirY: 1,
    scrollDirX: 0,
    frames: new Map(),
    frameSlots: new Map(),
    deferredFrames: new Map([["n10", { hostSlot: 0, depth: 1 }], ["n11", { hostSlot: 0, depth: 1 }]]),
  };
  const res = await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(res.ops.length, 0);
  assert.equal(Boolean(res.morePending), false, "no-progress rebalance must never return morePending=true");
});

test("row 2963: MirrorFrames.attach defers off-screen frames, caps delta batch to maxAttach=4 in parallel, and rebalance mounts bounded parallel waves", async () => {
  const viewport = { width: 1280, height: 800 };
  // 6 on-screen frames + 2 far off-screen frames (y = 5000, 5600)
  const rects = {
    n10: [0, 50, 300, 200],
    n11: [320, 50, 300, 200],
    n12: [640, 50, 300, 200],
    n13: [960, 50, 300, 200],
    n14: [0, 300, 300, 200],
    n15: [320, 300, 300, 200],
    n16: [0, 5000, 300, 200],
    n17: [0, 5600, 300, 200],
  };
  let active = 0, maxActive = 0;
  const frames = new MirrorFrames({
    host: { pageSize: () => viewport },
    evaluate: async (_w, expr) => expr.includes(".frameRects(") ? rects : null,
    opaque: () => {},
    regions: { retireSlot: () => {} },
    parentWorld: s => s.world,
  });
  frames.owners = async () => new Map(Object.keys(rects).map((id, i) => [id, { id: `f-${i}`, url: `https://embed.example/${i}` }]));
  frames.mount = async (_host, _hostSlot, stream, owner, frame) => {
    active++;
    maxActive = Math.max(maxActive, active);
    await new Promise(r => setTimeout(r, owner === "n10" ? 35 : 10));
    active--;
    const slot = ++stream.frameSlot;
    stream.frames.set(owner, { slot, owner, child: { frame }, hostSlot: 0, depth: 1 });
    stream.deferredFrames?.delete(owner);
    return {
      records: [{ id: `n${slot * 1e6 + 1}`, parent: owner, kind: "document" }],
      ops: [],
      sheetOps: [],
      resources: [],
    };
  };
  const stream = {
    tab_id: "t1",
    world: { ref: "m" },
    frameSlot: 0,
    scrollDirY: 0,
    scrollDirX: 0,
    frames: new Map(),
    frameSlots: new Map(),
    deferredFrames: new Map(),
    scrollRebalancePending: false,
  };
  const ids = Object.keys(rects);
  const res = await frames.attach(stream.world, stream, ids, {}, { tab_id: "t1" }, 0, 1, false, null, { deferOffscreen: true, maxAttach: 4 });
  assert.equal(stream.frames.size, 4, "delta attach mounts at most maxAttach=4 visible frames in one packet");
  assert.equal(maxActive, 4, `delta attach runs up to 4 mounts in parallel (observed ${maxActive})`);
  assert.deepEqual(res.records.map(r => r.parent), ["n10", "n11", "n12", "n13"], "parallel attach keeps deterministic priority order");
  assert.equal(stream.deferredFrames.has("n14"), true, "overflow visible frame n14 deferred");
  assert.equal(stream.deferredFrames.has("n16"), true, "off-screen frame n16 deferred");
  assert.equal(stream.scrollRebalancePending, true, "overflow visible frames arm scrollRebalancePending");

  // Rebalance mounts remaining frames in bounded parallel waves.
  maxActive = 0;
  const reb = await frames.rebalance(stream, {}, { tab_id: "t1" });
  assert.equal(reb.ops.length, 4, "rebalance mounts remaining 4 frames in one wave");
  assert.ok(maxActive >= 2, `rebalance mounts concurrently (observed ${maxActive})`);
  assert.equal(stream.frames.size, 8);
});

test("row 2963: processDelta defers foreign frames during scrollBurst, skips child drain on scrollPacket, and skips scrollStill tiles during scrollBurst", async () => {
  let attachCalls = 0, drainCalls = 0, tilesStillArgs = [];
  const makeFixture = () => {
    const tab = { tab_id: "t1", target_id: "T1", document_id: "D1", url: "https://www.cnbc.com/" };
    const browser = {
      documentIdsByTarget: new Map([["T1", "D1"]]),
      sessionsByTarget: new Map([["T1", "S1"]]),
      connection: { isOpen: () => true, send: async () => ({}) },
    };
    const world = { ref: "m", connection: browser.connection, sessionId: "S1", contextId: 1, frame: { id: "F1", loaderId: "D1", url: tab.url } };
    const stream = {
      id: "s1", wire: 2, tab_id: "t1", generation: 1, issued: 1, acked: 1, resetAt: 1,
      document_id: "D1", policy: "p1", layoutKey: "1280x800#0", fallback: null,
      world, frames: new Map(), frameSlots: new Map(), frameSlot: 0, deferredFrames: new Map(),
      resources: new Map(), ownScrolls: new Map(), attrSequence: new Map(),
      introduced: new Map(), identity: new Map(),
      tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
      header: {}, sentScroll: [0, 0], pageScroll: "[0,0]",
      hasOpaque: true, scrollTilesPending: false, movedAt: 0, scrollInputAt: 0, scrollInputSlot: 0,
    };
    const host = {
      protection: "p1", generation: 1, browser,
      tabs: new Map([["t1", tab]]), scales: new Map([["t1", 1]]),
      pageSize: () => ({ width: 1280, height: 800 }),
      layoutRevision: () => 0,
      displays: new Map(),
    };
    const service = { host, streams: new Map([["s1", stream]]), require: () => stream };
    const mirror = new Mirror2(service);
    mirror.world = async () => world;
    mirror.syncScriptFonts = async () => false;
    mirror.regions = { record() {}, revalidateStreamLeases() {}, endDirectLeases() {} };
    mirror.frames.attach = async () => { attachCalls++; return { records: [], ops: [], sheetOps: [], opaque: [], resources: [] }; };
    mirror.frames.drain = async () => { drainCalls++; return { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false }; };
    mirror.tiles = async (_w, _t, _s, _reset, still, _noOpaque, force) => { tilesStillArgs.push({ still, force }); return []; };
    return { mirror, stream };
  };

  // 1) During scrollBurst: foreign iframes added in processDelta are deferred to deferredFrames (0 attach calls) and scrollStill does NOT force tiles.
  {
    const { mirror, stream } = makeFixture();
    stream.scrollInputAt = Date.now();
    stream.scrollTilesPending = true;
    stream.movedAt = Date.now() - 500; // SETTLE_MS elapsed, but still inside scrollBurst!
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes(".drain(")) {
        return {
          ops: [{
            op: "children", id: "n1", children: ["n30"],
            nodes: [{ id: "n30", parent: "n1", kind: "frame", foreign: true, size: [400, 300] }],
          }],
          resources: [], sheets: [], changed: [], scroll: [0, 0],
          focused: null, focus_visible: false, selection: null, fragment: null,
          font_failures: [], snapshot_complete: true, opaque: true, loaded: 0,
        };
      }
      return {};
    };
    await mirror.build(stream, { subscription_id: "s1", after_sequence: 1, generation: 1 }, "scope", Date.now() + 5000);
    assert.equal(attachCalls, 0, "scrollBurst delta must defer foreign iframes instead of calling frames.attach()");
    assert.equal(stream.deferredFrames.has("n30"), true, "deferred foreign iframe queued in deferredFrames");
    assert.equal(stream.scrollRebalancePending, true, "scrollRebalancePending armed for post-burst rebalance");
    assert.equal(tilesStillArgs[0].still, false, "scrollBurst must not run tiles() even when scrollTilesDue is true");
    assert.equal(tilesStillArgs[0].force, false, "scrollStill must stay false during scrollBurst");
  }

  // 2) After scrollBurst (> 250 ms), a scrollPacket (scrollY moved) still skips frames.drain().
  {
    const { mirror, stream } = makeFixture();
    stream.scrollInputAt = Date.now() - 350; // scrollBurst expired
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes(".drain(")) {
        return {
          ops: [], resources: [], sheets: [], changed: [], scroll: [0, 420],
          focused: null, focus_visible: false, selection: null, fragment: null,
          font_failures: [], snapshot_complete: true, opaque: false, loaded: 0,
        };
      }
      return {};
    };
    await mirror.build(stream, { subscription_id: "s1", after_sequence: 1, generation: 1 }, "scope", Date.now() + 5000);
    assert.equal(drainCalls, 0, "scrollPacket (scrollY moved) skips frames.drain() even after 250ms scrollBurst");
  }

  // 3) Review P2: 8 visible delta frames outside burst mount <= 4 in packet 1 (no same-packet rebalance);
  //    the remaining 4 mount only on the next credit's rebalance.
  {
    const tab = { tab_id: "t1", target_id: "T1", document_id: "D1", url: "https://www.figma.com/" };
    const browser = {
      documentIdsByTarget: new Map([["T1", "D1"]]),
      sessionsByTarget: new Map([["T1", "S1"]]),
      connection: { isOpen: () => true, send: async () => ({}) },
    };
    const world = { ref: "m", connection: browser.connection, sessionId: "S1", contextId: 1, frame: { id: "F1", loaderId: "D1", url: tab.url } };
    const ids = ["n40", "n41", "n42", "n43", "n44", "n45", "n46", "n47"];
    const rects = Object.fromEntries(ids.map((id, i) => [id, [(i % 4) * 200, Math.floor(i / 4) * 200, 180, 160]]));
    const stream = {
      id: "s1", wire: 2, tab_id: "t1", generation: 1, issued: 1, acked: 1, resetAt: 1,
      document_id: "D1", policy: "p1", layoutKey: "1280x800#0", fallback: null,
      world, frames: new Map(), frameSlots: new Map(), frameSlot: 0, deferredFrames: new Map(),
      resources: new Map(), ownScrolls: new Map(), attrSequence: new Map(),
      introduced: new Map(), identity: new Map(),
      tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
      header: {}, sentScroll: [0, 0], pageScroll: "[0,0]",
      hasOpaque: false, scrollTilesPending: false, movedAt: 0, scrollInputAt: 0, scrollInputSlot: 0,
    };
    const host = {
      protection: "p1", generation: 1, browser,
      tabs: new Map([["t1", tab]]), scales: new Map([["t1", 1]]),
      pageSize: () => ({ width: 1280, height: 800 }),
      layoutRevision: () => 0,
      displays: new Map(),
    };
    const service = { host, streams: new Map([["s1", stream]]), require: () => stream };
    const mirror = new Mirror2(service);
    mirror.world = async () => world;
    mirror.syncScriptFonts = async () => false;
    mirror.regions = { record() {}, revalidateStreamLeases() {}, endDirectLeases() {} };
    mirror.tiles = async () => [];
    mirror.frames.owners = async () => new Map(ids.map((id, i) => [id, { id: `f-${i}`, url: `https://embed.example/${i}` }]));
    mirror.frames.mount = async (_host, _hostSlot, s, owner, frame, _p, _t, _d, _hb, releaseSlot) => {
      releaseSlot?.();
      const slot = ++s.frameSlot;
      s.frames.set(owner, { slot, owner, child: { frame }, hostSlot: 0, depth: 1 });
      s.deferredFrames?.delete(owner);
      return { records: [{ id: `n${slot * 1e6 + 1}`, parent: owner, kind: "document" }], ops: [], sheetOps: [], resources: [] };
    };
    mirror.frames.drain = async () => ({ ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false });
    let drainIdx = 0;
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes(".frameRects(")) return rects;
      if (expr.includes(".drain(")) {
        drainIdx++;
        if (drainIdx === 1) {
          return {
            ops: [{ op: "children", id: "n1", children: ids, nodes: ids.map(id => ({ id, parent: "n1", kind: "frame", foreign: true, size: [180, 160] })) }],
            resources: [], sheets: [], changed: [], scroll: [0, 0],
            focused: null, focus_visible: false, selection: null, fragment: null,
            font_failures: [], snapshot_complete: true, opaque: false, loaded: 0,
          };
        }
        return {
          ops: [], resources: [], sheets: [], changed: [], scroll: [0, 0],
          focused: null, focus_visible: false, selection: null, fragment: null,
          font_failures: [], snapshot_complete: true, opaque: false, loaded: 0,
        };
      }
      return {};
    };
    await mirror.build(stream, { subscription_id: "s1", after_sequence: 1, generation: 1 }, "scope", Date.now() + 5000);
    assert.equal(stream.frames.size, 4, "first processDelta packet must mount <= 4 frames and defer rebalance to next credit");
    assert.equal(stream.deferredFrames.size, 4, "remaining 4 frames stay deferred until next credit");
    assert.equal(stream.scrollRebalancePending, true, "scrollRebalancePending stays armed for next credit");

    stream.acked = stream.issued;
    await mirror.build(stream, { subscription_id: "s1", after_sequence: stream.issued, generation: 1 }, "scope", Date.now() + 5000);
    assert.equal(stream.frames.size, 8, "next credit rebalance mounts remaining 4 frames");
    assert.equal(stream.deferredFrames.size, 0, "all deferred frames mounted");
  }
});
