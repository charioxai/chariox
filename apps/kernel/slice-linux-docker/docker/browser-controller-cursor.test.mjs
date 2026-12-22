import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";

import { cursorAt, readPointerCursor } from "./browser-controller-cursor.mjs";

function runCursorAt(globals, x, y) {
  return vm.runInNewContext(`(${cursorAt})(${x},${y})`, globals);
}

function makeRect(left, top, right, bottom) {
  return { left, top, right, bottom, width: right - left, height: bottom - top };
}

function makeRangeDoc(stylesByElement, hitRectsByNode, rootHit) {
  const defaultView = {
    getComputedStyle(element) {
      return stylesByElement.get(element) ?? { cursor: "auto", userSelect: "auto", paddingLeft: "0px", paddingTop: "0px" };
    },
  };
  const doc = {
    defaultView,
    elementFromPoint() { return rootHit; },
    createRange() {
      let target = null;
      return {
        selectNodeContents(node) { target = node; },
        getClientRects() { return hitRectsByNode.get(target) ?? []; },
      };
    },
  };
  return { doc, defaultView };
}

test("cursorAt follows assignedSlot chains for slotted light-DOM text on a shadow host", () => {
  const styles = new Map();
  const rects = new Map();
  const innerSlot = { localName: "slot", assignedSlot: null, isContentEditable: false };
  const outerSlot = { localName: "slot", assignedSlot: innerSlot, isContentEditable: false };
  const textNode = { nodeType: 3, textContent: "Open article", assignedSlot: outerSlot };
  const host = {
    localName: "x-link",
    childNodes: [textNode],
    isContentEditable: false,
    shadowRoot: { elementFromPoint() { return host; } },
  };
  const { doc, defaultView } = makeRangeDoc(styles, rects, host);
  host.ownerDocument = doc;
  outerSlot.ownerDocument = doc;
  innerSlot.ownerDocument = doc;
  styles.set(host, { cursor: "auto", userSelect: "auto" });
  styles.set(innerSlot, { cursor: "pointer", userSelect: "auto" });
  rects.set(textNode, [makeRect(10, 10, 120, 30)]);

  assert.equal(runCursorAt({ document: doc, window: defaultView }, 25, 20), "pointer");
  // Outside the slotted text box, the host's own style applies.
  assert.equal(runCursorAt({ document: doc, window: defaultView }, 200, 20), "default");
});

test("cursorAt honors shadow-tree user-select:none and explicit overrides over host cursor", () => {
  const styles = new Map();
  const rects = new Map();
  const slot = { localName: "slot", assignedSlot: null, isContentEditable: false };
  const textNode = { nodeType: 3, textContent: "Badge", assignedSlot: slot };
  const host = {
    localName: "x-badge",
    childNodes: [textNode],
    isContentEditable: false,
    shadowRoot: { elementFromPoint() { return host; } },
  };
  const { doc, defaultView } = makeRangeDoc(styles, rects, host);
  host.ownerDocument = doc;
  slot.ownerDocument = doc;
  rects.set(textNode, [makeRect(10, 10, 100, 30)]);

  // Shadow ancestor user-select:none suppresses the I-beam on slotted text.
  styles.set(host, { cursor: "auto", userSelect: "auto" });
  styles.set(slot, { cursor: "auto", userSelect: "none" });
  assert.equal(runCursorAt({ document: doc, window: defaultView }, 20, 20), "default");

  // Shadow ancestor explicit cursor overrides an explicit host cursor.
  styles.set(host, { cursor: "wait", userSelect: "auto" });
  styles.set(slot, { cursor: "not-allowed", userSelect: "auto" });
  assert.equal(runCursorAt({ document: doc, window: defaultView }, 20, 20), "not-allowed");

  // Selectable slotted text with cursor:auto still reports the text I-beam.
  styles.set(host, { cursor: "auto", userSelect: "auto" });
  styles.set(slot, { cursor: "auto", userSelect: "auto" });
  assert.equal(runCursorAt({ document: doc, window: defaultView }, 20, 20), "text");
});

test("cursorAt guards zero-scaled iframes and uses the owning window getComputedStyle for nested iframes", () => {
  const zeroFrame = {
    localName: "iframe",
    offsetWidth: 200,
    offsetHeight: 100,
    clientLeft: 0,
    clientTop: 0,
    contentDocument: null,
    getBoundingClientRect() { return makeRect(0, 0, 0, 0); },
  };
  const styles = new Map([[zeroFrame, { paddingLeft: "0px", paddingTop: "0px", cursor: "auto" }]]);
  const { doc, defaultView } = makeRangeDoc(styles, new Map(), zeroFrame);
  zeroFrame.ownerDocument = doc;

  assert.equal(runCursorAt({ document: doc, window: defaultView }, 0, 0), "default");

  // Nested same-origin iframe whose inner iframe has padding read from the inner window's getComputedStyle.
  let innerStyleCalls = 0;
  const innerLink = { localName: "a", childNodes: [], isContentEditable: false };
  const deepStyles = new Map([[innerLink, { cursor: "pointer", userSelect: "auto" }]]);
  const deepDoc = makeRangeDoc(deepStyles, new Map(), innerLink).doc;
  innerLink.ownerDocument = deepDoc;

  const innerFrame = {
    localName: "iframe",
    offsetWidth: 100,
    offsetHeight: 50,
    clientLeft: 0,
    clientTop: 0,
    contentDocument: deepDoc,
    getBoundingClientRect() { return makeRect(10, 10, 110, 60); },
  };
  const midDoc = {
    defaultView: {
      getComputedStyle(el) {
        if (el === innerFrame) innerStyleCalls += 1;
        return { paddingLeft: "8px", paddingTop: "4px", cursor: "auto" };
      },
    },
    elementFromPoint() { return innerFrame; },
  };
  innerFrame.ownerDocument = midDoc;

  const outerFrame = {
    localName: "iframe",
    offsetWidth: 200,
    offsetHeight: 100,
    clientLeft: 0,
    clientTop: 0,
    contentDocument: midDoc,
    getBoundingClientRect() { return makeRect(0, 0, 200, 100); },
  };
  const topDoc = {
    defaultView: {
      getComputedStyle(el) {
        if (el !== outerFrame) throw new Error("used outer window getComputedStyle for inner iframe");
        return { paddingLeft: "0px", paddingTop: "0px", cursor: "auto" };
      },
    },
    elementFromPoint() { return outerFrame; },
  };
  outerFrame.ownerDocument = topDoc;

  assert.equal(
    runCursorAt({ document: topDoc, window: topDoc.defaultView, getComputedStyle: topDoc.defaultView.getComputedStyle }, 30, 25),
    "pointer",
  );
  assert.equal(innerStyleCalls, 1);
});

test("readPointerCursor evaluates serialized cursorAt cleanly and validates allowed cursor keywords", async () => {
  const evalCalls = [];
  const browser = {
    focusWorldsByTarget: new Map(),
    async ensureConnection() {
      return {
        async send(method, params) {
          if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "doc-1" } } };
          if (method === "Runtime.evaluate") {
            evalCalls.push(params.expression);
            return { result: { type: "string", value: "pointer" } };
          }
          throw new Error(`unexpected ${method}`);
        },
      };
    },
    async ensureTargetSession() { return "sess-1"; },
    async ensureFocusWorld() { return { contextId: 7 }; },
  };

  const cursor = await readPointerCursor(browser, { target_id: "t-1", document_id: "doc-1", x: 12, y: 34 });
  assert.equal(cursor, "pointer");
  assert.equal(evalCalls.length, 1);
  assert.match(evalCalls[0], /^\(function cursorAt\(x, y\)/);
  assert.ok(!evalCalls[0].startsWith("(export "), "serialized expression must not contain export keyword");
});
