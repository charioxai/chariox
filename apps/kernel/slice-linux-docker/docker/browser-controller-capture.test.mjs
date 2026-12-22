// Row 1449: verify clipboard capture survives copy-button unmount/GC and captureBrowserValue wakes on AbortSignal.
import test from "node:test";
import assert from "node:assert/strict";
import { captureBrowserValue } from "./browser-controller-capture.mjs";

test("Row 1449: clipboard capture reads and restores main-world slot even when copy button backendNodeId is gone after click", async () => {
  let buttonMounted = true;
  let installedSlot = null;
  let restoredSlot = null;
  const url = "https://example.test/keys";
  const secret = "sk_test_unmounted_copy_button";

  const connection = {
    async send(method, params) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "doc-1", url } } };
      if (method === "DOM.resolveNode") {
        if (!buttonMounted) throw new Error("No node with given id found");
        return { object: { objectId: "btn-1" } };
      }
      if (method === "Runtime.callFunctionOn") {
        installedSlot = params.arguments[0].value;
        return { result: { value: { value: true } } };
      }
      if (method === "Runtime.evaluate") {
        if (params.expression.includes("?.restore()")) {
          restoredSlot = installedSlot;
          return { result: { value: true } };
        }
        return { result: { value: { value: secret } } };
      }
      return {};
    },
  };

  const value = await captureBrowserValue({
    connection,
    sessionId: "s1",
    targetId: "t1",
    documentId: "doc-1",
    nodeRef: "backend:42",
    read: "clipboard",
    expectedDocumentUrl: url,
    click: async () => {
      // Simulate modal closing and unmounting the copy button immediately on click.
      buttonMounted = false;
    },
  });

  assert.equal(value, secret);
  assert.ok(installedSlot, "clipboard recorder slot was installed");
  assert.equal(restoredSlot, installedSlot, "clipboard recorder must still be restored via Runtime.evaluate after button unmount");
});

test("Row 1449: captureBrowserValue wakes immediately on AbortSignal during poll wait", async () => {
  const controller = new AbortController();
  const url = "https://example.test/keys";
  let reads = 0;

  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "f1", loaderId: "doc-1", url } } };
      if (method === "DOMSnapshot.captureSnapshot") return { strings: ["f1"], documents: [{ frameId: 0, nodes: { backendNodeId: [42] } }] };
      if (method === "Page.createIsolatedWorld") return { executionContextId: 1 };
      if (method === "DOM.resolveNode") return { object: { objectId: "node-1" } };
      if (method === "Runtime.callFunctionOn") {
        reads++;
        if (reads === 1) setTimeout(() => controller.abort(), 5);
        return { result: { value: { value: "" } } };
      }
      return {};
    },
  };

  const startedAt = performance.now();
  await assert.rejects(
    () => captureBrowserValue({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      nodeRef: "backend:42",
      read: "node",
      expectedDocumentUrl: url,
      timeoutMs: 10_000,
      signal: controller.signal,
    }),
    { code: "browser_action_cancelled" },
  );
  assert.ok(performance.now() - startedAt < 250, "abort must wake capture poll well before 10s timeout");
});
