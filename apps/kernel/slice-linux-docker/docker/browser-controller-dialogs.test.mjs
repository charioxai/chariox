// Row 1449: BrowserDialogDefaults disconnect cleanup and answering-set release regressions.
import test from "node:test";
import assert from "node:assert/strict";
import { BrowserDialogDefaults } from "./browser-controller-dialogs.mjs";

test("Row 1449: BrowserDialogDefaults clears all dialog state on Chariox.browserDisconnected even with null targetId", () => {
  const dialogs = new BrowserDialogDefaults();
  dialogs.observe(
    { method: "Page.javascriptDialogOpening", params: { type: "prompt", message: "Enter code", defaultPrompt: "abc", url: "https://example.com" } },
    "t1",
    "doc-1",
  );
  const [open] = dialogs.pending();
  assert.ok(open?.dialog_id);
  assert.equal(dialogs.claim("t1", open.dialog_id, "doc-1"), true);
  assert.equal(dialogs.get("t1", "doc-1"), "abc");

  // Browser disconnect arrives with targetId === null.
  dialogs.observe({ method: "Chariox.browserDisconnected", params: {} }, null, null);
  assert.deepEqual(dialogs.pending(), [], "all pending dialogs cleared on browser disconnect");
  assert.equal(dialogs.get("t1", "doc-1"), undefined, "prompt default cleared on browser disconnect");
  assert.equal(dialogs.answering.size, 0, "in-flight answering claims cleared on browser disconnect");
});

test("Row 1449: closing, navigating, replacing, or deleting a dialog releases its answering claim", () => {
  const dialogs = new BrowserDialogDefaults();
  for (const [label, closeAction] of [
    ["closed", (d) => d.observe({ method: "Page.javascriptDialogClosed", params: {} }, "t1", "doc-1")],
    ["destroyed", (d) => d.observe({ method: "Target.targetDestroyed", params: {} }, "t1", "doc-1")],
    ["navigated", (d) => d.observe({ method: "Page.frameNavigated", params: { frame: {} } }, "t1", "doc-1")],
    ["deleted", (d) => d.delete("t1")],
    ["replaced", (d) => d.observe({ method: "Page.javascriptDialogOpening", params: { type: "alert", message: "next", url: "https://example.com" } }, "t1", "doc-1")],
  ]) {
    dialogs.clear();
    dialogs.observe(
      { method: "Page.javascriptDialogOpening", params: { type: "confirm", message: "ok?", url: "https://example.com" } },
      "t1",
      "doc-1",
    );
    const [first] = dialogs.pending();
    assert.equal(dialogs.claim("t1", first.dialog_id, "doc-1"), true, label);
    assert.equal(dialogs.answering.has(first.dialog_id), true, label);
    closeAction(dialogs);
    assert.equal(dialogs.answering.has(first.dialog_id), false, `${label} must release stale answering claim`);
  }
});
