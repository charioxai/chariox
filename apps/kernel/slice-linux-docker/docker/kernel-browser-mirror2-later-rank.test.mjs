// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Regression tests for serializeTree's `later` queue ranking invariant (flushThen / reprioritize / hasInBand / Row 2134).
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

function makeObserverHarness({ innerWidth = 800, innerHeight = 600 } = {}) {
  let clock = 1000;
  let rectCalls = 0;
  const allElements = [];

  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static', float: 'none',
    writingMode: 'horizontal-tb', boxSizing: 'content-box', columnCount: 'auto', columnWidth: 'auto',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingRight: '0px', paddingTop: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderRightWidth: '0px', borderTopWidth: '0px', borderBottomWidth: '0px',
    marginTop: '0px', marginBottom: '0px', marginLeft: '0px', marginRight: '0px',
  };

  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'test',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, fullscreenElement: null, hidden: false, visibilityState: 'visible',
    addEventListener() {}, removeEventListener() {},
    getSelection: () => null, childNodes: [],
    getElementsByTagName: tag => (tag === '*' ? allElements : allElements.filter(el => el.localName === tag)),
    querySelectorAll: () => [],
  };

  const makeEl = (tag, parent, rect, attrs = {}, onRect = null) => {
    const attrMap = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      get attributes() { return [...attrMap.entries()].map(([name, value]) => ({ name, value })); },
      childNodes: [], children: [],
      get firstChild() { return this.childNodes[0] ?? null; },
      get firstElementChild() { return this.children[0] ?? null; },
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, baseURI: doc.baseURI,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      getAttribute: name => (attrMap.has(name) ? attrMap.get(name) : null),
      hasAttribute: name => attrMap.has(name),
      getRootNode: () => doc,
      getBoundingClientRect() {
        rectCalls++;
        if (onRect) onRect(this);
        return {
          x: rect.left, y: rect.top,
          left: rect.left, top: rect.top,
          width: rect.width, height: rect.height,
          right: rect.left + rect.width, bottom: rect.top + rect.height,
        };
      },
      matches: sel => sel === ':defined',
      querySelectorAll: () => [],
      _style: { ...defaultStyle },
      _rect: rect,
    };
    if (parent) {
      parent.childNodes.push(el);
      if (parent.children) parent.children.push(el);
    }
    allElements.push(el);
    return el;
  };

  const makeText = (parent, data) => {
    const t = { nodeType: 3, data, length: data.length, parentNode: parent, ownerDocument: doc, isConnected: true };
    parent.childNodes.push(t);
    return t;
  };

  const html = makeEl('html', doc, { left: 0, top: 0, width: innerWidth, height: 100000 });
  doc.documentElement = html;
  const head = makeEl('head', html, { left: 0, top: 0, width: 0, height: 0 });
  doc.head = head;
  const body = makeEl('body', html, { left: 0, top: 0, width: innerWidth, height: 100000 });
  doc.body = body;

  const sandbox = {
    document: doc,
    innerWidth, innerHeight, scrollX: 0, scrollY: 0, devicePixelRatio: 1,
    visualViewport: { scale: 1, offsetLeft: 0, offsetTop: 0, width: innerWidth, height: innerHeight, addEventListener() {}, removeEventListener() {} },
    addEventListener() {}, removeEventListener() {},
    getComputedStyle: el => el._style ?? defaultStyle,
    performance: { now: () => clock, getEntriesByName: () => [] },
    MutationObserver: FakeMutationObserver,
    PerformanceObserver: FakePerformanceObserver,
    AbortController, URL, WeakMap, WeakSet, Map, Set, Symbol, Math, Number, String, Array, Object, JSON, Promise, RegExp, Error, TypeError,
    setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
    requestAnimationFrame: () => 1, cancelAnimationFrame() {},
    CSS: { supports: () => true },
    HTMLInputElement: class {}, HTMLTextAreaElement: class {}, HTMLSelectElement: class {},
    HTMLImageElement: class {}, HTMLMediaElement: class {}, HTMLVideoElement: class {},
    HTMLCanvasElement: class {}, HTMLIFrameElement: class {}, HTMLElement: class {},
    Element: class {}, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  sandbox.top = sandbox;
  doc.defaultView = sandbox;

  const install = () => {
    const ctx = vm.createContext(sandbox);
    vm.runInContext('window = globalThis; top = globalThis; self = globalThis; document.defaultView = globalThis;', ctx);
    vm.runInContext(mirror2ObserverExpression(), ctx);
    return ctx.__charioxMirror2.get('t1');
  };

  return {
    doc, body, makeEl, makeText, install,
    get clock() { return clock; },
    set clock(v) { clock = v; },
    get rectCalls() { return rectCalls; },
    resetRectCalls() { rectCalls = 0; },
  };
}

function collectText(packet) {
  const texts = [];
  const take = rows => {
    for (const row of rows ?? []) {
      if (!row) continue;
      if (row.kind === 'text') texts.push(row.text);
      else if (Array.isArray(row) && row[2] === 0) texts.push(row[3]);
    }
  };
  take(packet.nodes);
  for (const op of packet.ops ?? []) {
    if (op.op === 'children') take(op.nodes);
  }
  return texts;
}

test('reprioritize() does not throw when flushThen() pushes a deferred node during a cached rankLater() window', () => {
  const h = makeObserverHarness();
  const top = h.makeEl('div', h.body, { left: 0, top: 0, width: 800, height: 100 }, { id: 'top' });
  h.makeText(top, 'visible-top');

  // Deferred during initial viewportScan (top 800 > 600 * 1.25 = 750), but inside scroll band (800 - 600 = 200 <= 1200).
  const carrier = h.makeEl('div', h.body, { left: 0, top: 800, width: 800, height: 300 }, { id: 'carrier' });
  // Enough children to exceed chunk()'s 256-step minimum before visiting the far deferred child.
  for (let i = 0; i < 160; i++) {
    const item = h.makeEl('span', carrier, { left: 0, top: 810, width: 100, height: 20 });
    h.makeText(item, `c-${i}`);
  }
  // Far off-screen child inside carrier: during streaming walk (deferral.walked=true), visit() marks it
  // record.deferred and sets walk.then = { ..., later: true }. Advancing the synthetic clock by +10 ms
  // when visit() measures it ends chunk() right at that step (performance.now() >= end) while keeping
  // rankLater()'s 100 ms cache live for the immediately following drain().
  let triggeredStop = false;
  const farChild = h.makeEl(
    'div',
    carrier,
    { left: 0, top: 5000, width: 800, height: 100 },
    { id: 'far-child' },
    () => {
      if (!triggeredStop && h.clock >= 1010) {
        triggeredStop = true;
        h.clock += 10;
      }
    },
  );
  h.makeText(farChild, 'far-child-text');

  // Sibling waiting in `later` so later.length > 0 when reprioritize() runs.
  const waiting = h.makeEl('div', h.body, { left: 0, top: 900, width: 800, height: 100 }, { id: 'waiting' });
  h.makeText(waiting, 'waiting-text');

  const obs = h.install();
  const snap = obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_viewport_complete, true);
  assert.equal(snap.snapshot_complete, false);

  h.clock = 1010;
  // Drain 1 pops `carrier` (caching rankLater() at t=1010) and stops right after visit(farChild)
  // sets walk.then.later = true (t=1020, only 10 ms into rankLater()'s 100 ms cache).
  obs.drain();
  assert.equal(triggeredStop, true, 'test setup must stop chunk right after farChild was deferred');

  // Drain 2 enters chunk() -> reprioritize() -> flushThen() pushes farChild into `later` -> rankLater()
  // hits cache -> must NOT throw TypeError reading later.at(-1).rank[0].
  h.clock += 1;
  assert.doesNotThrow(() => obs.drain(), 'reprioritize must never see an unranked entry at later.at(-1)');
});

test('a far deferred push from flushThen() does not pause or hide a waiting near entry in later', () => {
  const h = makeObserverHarness();
  const top = h.makeEl('div', h.body, { left: 0, top: 0, width: 800, height: 100 }, { id: 'top' });
  h.makeText(top, 'visible-top');

  // Carrier pops first from `later` (closest: top=800); its last child is far off-screen (top=5000),
  // which flushThen() pushes onto `later` right before `carrier` finishes and `stack` empties.
  const carrier = h.makeEl('div', h.body, { left: 0, top: 800, width: 800, height: 100 }, { id: 'carrier' });
  const farChild = h.makeEl('div', carrier, { left: 0, top: 5000, width: 800, height: 100 }, { id: 'far-child' });
  h.makeText(farChild, 'far-child-text');

  // Near siblings waiting in `later` (top=900 and top=1000, both inside scroll band).
  const near = h.makeEl('div', h.body, { left: 0, top: 900, width: 800, height: 100 }, { id: 'near' });
  h.makeText(near, 'near-sibling-text');
  const near2 = h.makeEl('div', h.body, { left: 0, top: 1000, width: 800, height: 100 }, { id: 'near2' });
  h.makeText(near2, 'near2-sibling-text');

  const obs = h.install();
  obs.snapshot([], { viewport_first: true });

  // Drain within the same 100 ms rankLater cache window: `carrier` pushes `farChild` via flushThen(),
  // finishes its frame, and `next()` checks `later.at(-1)` — it must deliver `near` then `near2` in
  // nearest-first order, NOT pause on `farChild`.
  const delta = obs.drain();
  const seen = collectText(delta).filter(t => t.endsWith('-sibling-text'));
  assert.deepEqual(seen, ['near-sibling-text', 'near2-sibling-text'], `expected near siblings in order without pausing; got ${JSON.stringify(seen)}`);
});

test('a nearer deferred push from flushThen() is placed ahead of farther waiting entries', () => {
  const h = makeObserverHarness();
  const top = h.makeEl('div', h.body, { left: 0, top: 0, width: 800, height: 100 }, { id: 'top' });
  h.makeText(top, 'visible-top');

  // Carrier (top=800) pops first; its child `closer` sits at top=850 (not deferred during streaming because
  // in-band, unless far? Instead place `closer` at top=5000 first, then move it to top=850? Even cleaner:
  // test two far entries pushed during streaming at top=9000 and top=3000, then flushAll/scroll).
  // Put carrier at top=800 with two far children: farFirst (top=9000) and farCloser (top=3000), plus
  // a sibling farSibling (top=6000) already in `later`. After scrolling to y=2800 (or flushing),
  // farCloser (3000) must be ordered ahead of farSibling (6000) and farFirst (9000).
  const carrier = h.makeEl('div', h.body, { left: 0, top: 800, width: 800, height: 100 }, { id: 'carrier' });
  const farA = h.makeEl('div', carrier, { left: 0, top: 9000, width: 800, height: 100 }, { id: 'far-9000' });
  h.makeText(farA, 'far-9000');
  const farB = h.makeEl('div', carrier, { left: 0, top: 3000, width: 800, height: 100 }, { id: 'far-3000' });
  h.makeText(farB, 'far-3000');

  const farSib = h.makeEl('div', h.body, { left: 0, top: 6000, width: 800, height: 100 }, { id: 'far-6000' });
  h.makeText(farSib, 'far-6000');

  const obs = h.install();
  obs.snapshot([], { viewport_first: true });
  obs.drain(); // processes carrier, pushes far-9000 and far-3000 via flushThen() while ranked cache is warm

  // Flush remaining deferred entries: verify all arrive, and nearest-first order places far-3000 before far-6000 before far-9000.
  obs.flushAll();
  const order = [];
  for (let i = 0; i < 10; i++) {
    const d = obs.drain();
    for (const t of collectText(d)) if (t.startsWith('far-')) order.push(t);
    if (d.snapshot_complete) break;
  }
  assert.deepEqual(order, ['far-3000', 'far-6000', 'far-9000']);
});

test('Row 2134: 10,000 waiting entries in later plus 250 flushThen pushes keep O(1) measurements per push', () => {
  const h = makeObserverHarness();
  const top = h.makeEl('div', h.body, { left: 0, top: 0, width: 800, height: 100 }, { id: 'top' });
  h.makeText(top, 'visible-top');

  // Carrier at top=800 contains 250 far off-screen subtrees that flushThen() pushes into `later`
  // while 10,000 far siblings are already waiting in `later`.
  const carrier = h.makeEl('div', h.body, { left: 0, top: 800, width: 800, height: 100 }, { id: 'carrier' });
  for (let i = 0; i < 250; i++) {
    const child = h.makeEl('div', carrier, { left: 0, top: 5000 + i * 20, width: 800, height: 16 });
    h.makeText(child, `nested-${i}`);
  }

  // 10,000 waiting off-screen siblings in `later`.
  for (let i = 0; i < 10_000; i++) {
    const row = h.makeEl('div', h.body, { left: 0, top: 10_000 + i * 20, width: 800, height: 16 });
    h.makeText(row, `row-${i}`);
  }

  const obs = h.install();
  const snap = obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_complete, false);
  // Drain until the initial viewport walk finishes (progressive=true because > 10,000 elements).
  for (let i = 0; i < 40 && !snap.snapshot_viewport_complete; i++) {
    const d = obs.drain();
    if (d.snapshot_viewport_complete) break;
  }

  h.resetRectCalls();
  const t0 = performance.now();
  // Verify carrier's 250 deferred children were actually walked and pushed into `later`
  // alongside the 10,000 waiting rows, without re-ranking all 10,000 rows per push.
  let deferredCarrierChildren = 0;
  for (let step = 0; step < 5; step++) {
    const d = obs.drain();
    for (const op of d.ops ?? []) {
      if (op.op === 'children') {
        for (const n of op.nodes ?? []) {
          if (n?.deferred) deferredCarrierChildren++;
        }
      }
    }
    if (!d.ops?.length) break;
  }
  const elapsedMs = performance.now() - t0;
  assert.equal(deferredCarrierChildren, 250, 'all 250 nested far children must be deferred into later');
  assert.ok(
    h.rectCalls < 30_000,
    `expected O(1) rect reads per flushThen push with 10,000 waiting entries, got ${h.rectCalls} (elapsed ${elapsedMs.toFixed(1)} ms)`,
  );
  assert.ok(
    elapsedMs < 2000,
    `expected draining 250 flushThen pushes over 10,000 waiting entries to stay fast, took ${elapsedMs.toFixed(1)} ms`,
  );
});
