import assert from "node:assert/strict";
import test from "node:test";

import { MirrorCssEvents } from "./kernel-browser-mirror2-css.mjs";

function makeFakeConnection() {
  const listeners = new Set();
  const calls = [];
  let failCallFunction = false;
  return {
    calls,
    setFailCallFunction(value) { failCallFunction = value; },
    subscribe(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    emit(message) {
      for (const fn of [...listeners]) fn(message);
    },
    async send(method, params, sessionId) {
      calls.push({ method, params, sessionId });
      if (method === "DOM.resolveNode") return { object: { objectId: `obj-${params.backendNodeId}` } };
      if (method === "Runtime.callFunctionOn" && failCallFunction) throw new Error("context gone");
      return {};
    },
  };
}

const flushTick = () => new Promise((resolve) => setTimeout(resolve, 10));

test("MirrorCssEvents marks adopted sheets on styleSheetAdded and styleSheetRemoved after enable", async () => {
  const connection = makeFakeConnection();
  const css = new MirrorCssEvents();
  await css.watch({ connection, sessionId: "s1", contextId: 11 }, "frame-1", "stream-1");
  connection.calls.length = 0;

  // Adopting a pre-populated CSSStyleSheet emits only styleSheetAdded (isConstructed: true).
  connection.emit({
    sessionId: "s1",
    method: "CSS.styleSheetAdded",
    params: { header: { styleSheetId: "cs-1", frameId: "frame-1", isConstructed: true } },
  });
  await flushTick();
  assert.deepEqual(
    connection.calls.filter((c) => c.method === "Runtime.evaluate").map((c) => c.params.expression),
    ['globalThis.__charioxMirror2?.sheetChanged("adopted")'],
  );

  connection.calls.length = 0;
  // Removing the adopted sheet emits only styleSheetRemoved.
  connection.emit({
    sessionId: "s1",
    method: "CSS.styleSheetRemoved",
    params: { styleSheetId: "cs-1" },
  });
  await flushTick();
  assert.deepEqual(
    connection.calls.filter((c) => c.method === "Runtime.evaluate").map((c) => c.params.expression),
    ['globalThis.__charioxMirror2?.sheetChanged("adopted")'],
  );

  css.release("stream-1");
});

test("MirrorCssEvents marks owner node when sheet.disabled toggles via styleSheetRemoved/Added and releases object on failure", async () => {
  const connection = makeFakeConnection();
  const css = new MirrorCssEvents();
  await css.watch({ connection, sessionId: "s1", contextId: 11 }, "frame-1", "stream-1");
  connection.calls.length = 0;

  // Enabling or dynamically adding a stylesheet with ownerNode marks that backend node.
  connection.emit({
    sessionId: "s1",
    method: "CSS.styleSheetAdded",
    params: { header: { styleSheetId: "sh-1", frameId: "frame-1", ownerNode: 42, isConstructed: false } },
  });
  await flushTick();
  assert.deepEqual(
    connection.calls.map((c) => c.method),
    ["DOM.resolveNode", "Runtime.callFunctionOn", "Runtime.releaseObject"],
  );
  assert.equal(connection.calls[0].params.backendNodeId, 42);

  // Disabling the sheet emits styleSheetRemoved; even if Runtime.callFunctionOn fails, objectId is still released.
  connection.calls.length = 0;
  connection.setFailCallFunction(true);
  connection.emit({
    sessionId: "s1",
    method: "CSS.styleSheetRemoved",
    params: { styleSheetId: "sh-1" },
  });
  await flushTick();
  assert.deepEqual(
    connection.calls.map((c) => c.method),
    ["DOM.resolveNode", "Runtime.callFunctionOn", "Runtime.releaseObject"],
  );
  assert.equal(connection.calls[2].params.objectId, "obj-42");

  css.release("stream-1");
});
