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
