import assert from "node:assert/strict";
import test from "node:test";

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
