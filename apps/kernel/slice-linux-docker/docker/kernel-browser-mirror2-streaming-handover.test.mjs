// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { installMirror2 } from './kernel-browser-mirror2-observer.mjs';

function makeObserverHarness({ readyState = 'loading', paintEntries = [], blockingLink = false, cardCount = 1 } = {}) {
  const mutationCallbacks = [];
  const paintCallbacks = [];
  const disconnected = { mutation: 0, paint: 0 };
  const docListeners = new Map();
  let now = 50;

  class FakeMutationObserver {
    constructor(cb) { this.cb = cb; mutationCallbacks.push(cb); }
    observe() {}
    disconnect() { disconnected.mutation++; }
  }
  class FakePerformanceObserver {
    constructor(cb) { this.cb = cb; this.type = null; }
    observe(opts) {
      this.type = opts?.type ?? null;
      if (this.type === 'paint') {
        paintCallbacks.push(this);
        if (opts?.buffered && paintEntries.length) {
          this.cb({ getEntries: () => [...paintEntries] });
        }
      }
    }
    disconnect() { if (this.type === 'paint') disconnected.paint++; }
  }

  const mkEl = (tag, y = 0, h = 40, attrs = []) => {
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/stream-slow',
      get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; },
      get firstChild() { return this.childNodes[0] ?? null; },
      get firstElementChild() { return this.childNodes.find(c => c.nodeType === 1) ?? null; },
      get lastElementChild() { return [...this.childNodes].reverse().find(c => c.nodeType === 1) ?? null; },
      getRootNode: () => doc,
      attributes: attrs, style: { cssText: '' },
      getAttribute: n => attrs.find(a => a.name === n)?.value ?? null,
      hasAttribute: n => attrs.some(a => a.name === n),
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y, width: 800, height: h, top: y, left: 0, right: 800, bottom: y + h }),
    };
    return el;
  };
  const mkText = (data, parent) => {
    const t = { nodeType: 3, data, parentNode: parent, isConnected: true, ownerDocument: null, getRootNode: () => doc };
    parent.childNodes.push(t);
    return t;
  };

  const html = mkEl('html', 0, 800);
  const head = mkEl('head', 0, 0);
  const body = mkEl('body', 0, 800);
  html.childNodes.push(head, body);
  head.parentNode = html;
  body.parentNode = html;
  const allEls = [html, head, body];

  let linkNode = null;
  if (blockingLink) {
    linkNode = mkEl('link', 0, 0, [{ name: 'rel', value: 'stylesheet' }, { name: 'href', value: 'https://example.test/slow.css' }]);
    linkNode.rel = 'stylesheet';
    linkNode.sheet = null;
    linkNode.disabled = false;
    head.childNodes.push(linkNode);
    linkNode.parentNode = head;
    allEls.push(linkNode);
  }

  for (let i = 0; i < cardCount; i++) {
    const h1 = mkEl(i === 0 ? 'h1' : 'p', i * 40, 32);
    mkText(i === 0 ? 'Committed — Still Loading' : `Row ${i}`, h1);
    body.childNodes.push(h1);
    h1.parentNode = body;
    allEls.push(h1);
  }

  const doc = {
    nodeType: 9, isConnected: true, documentElement: html, head, body, childNodes: [html],
    title: 'Committed Still Loading', readyState, compatMode: 'CSS1Compat',
    baseURI: 'https://example.test/stream-slow',
    location: { href: 'https://example.test/stream-slow', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getAnimations: () => [], getSelection: () => null,
    getElementsByTagName: () => allEls,
    querySelectorAll: sel => (sel === 'link[rel]' && linkNode ? [linkNode] : []),
    addEventListener(type, fn) { if (!docListeners.has(type)) docListeners.set(type, []); docListeners.get(type).push(fn); },
    removeEventListener() {},
  };
  html.parentNode = doc;
  for (const e of allEls) {
    e.ownerDocument = doc;
    for (const c of e.childNodes) if (c.nodeType === 3) c.ownerDocument = doc;
  }

  const timers = new Map();
  let nextTimerId = 1;
  let rafQueue = [];
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    visualViewport: { scale: 1, addEventListener() {}, removeEventListener() {} },
    performance: {
      now: () => (now += 0.01),
      getEntriesByType: type => (type === 'paint' ? [...paintEntries] : []),
    },
    getComputedStyle: () => ({
      display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
      rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible',
      fontFamily: 'sans-serif', position: 'static', float: 'none', overflowX: 'visible', overflowY: 'visible',
      boxSizing: 'border-box', marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px',
      borderTopWidth: '0px', borderBottomWidth: '0px', getPropertyValue: () => '',
    }),
    addEventListener() {}, removeEventListener() {}, URL, TextEncoder,
    setTimeout: (fn, ms) => { const id = nextTimerId++; timers.set(id, { fn, ms }); return id; },
    clearTimeout: id => { timers.delete(id); },
    requestAnimationFrame: fn => { rafQueue.push(fn); return rafQueue.length; },
    cancelAnimationFrame: () => { rafQueue = []; },
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;

  vm.runInNewContext(`(${installMirror2.toString()})(css => css, () => [], () => [], () => [])`, win);
  const obs = win.__charioxMirror2.get('s-row3080');

  return {
    obs, doc, body, linkNode, paintEntries, disconnected,
    fireFcp() {
      const entry = { name: 'first-contentful-paint', startTime: now };
      paintEntries.push(entry);
      for (const po of [...paintCallbacks]) po.cb({ getEntries: () => [entry] });
    },
    appendHeading(text) {
      const h1 = mkEl('h1', 0, 40);
      h1.ownerDocument = doc;
      const t = mkText(text, h1);
      t.ownerDocument = doc;
      body.childNodes.push(h1);
      h1.parentNode = body;
      allEls.push(h1);
      for (const cb of mutationCallbacks) cb([{ type: 'childList', target: body, addedNodes: [h1], removedNodes: [] }]);
    },
    flushRaf() { const q = rafQueue.splice(0); for (const fn of q) fn(); },
  };
}

test('Row 3080: streaming HTML with first-contentful-paint marks snapshot_viewport_complete immediately while readyState stays loading', () => {
  const { obs } = makeObserverHarness({
    readyState: 'loading',
    paintEntries: [{ name: 'first-contentful-paint', startTime: 42 }],
    cardCount: 1,
  });
  const snap = obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_complete, false, 'still-loading document is not snapshot_complete yet');
  assert.equal(snap.snapshot_viewport_complete, true, 'painted streaming document must mark snapshot_viewport_complete so viewer hands over like Chrome');
});

test('Row 3080: unpainted streaming HTML stays viewport-incomplete (never switches to empty white page) and wakes on FCP', async () => {
  const h = makeObserverHarness({ readyState: 'loading', paintEntries: [], cardCount: 0 });
  const snap = h.obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_complete, false);
  assert.equal(snap.snapshot_viewport_complete, false, 'unpainted loading document must keep old page until Chrome paints content');

  // Arm waitDrain before content + FCP arrive.
  const waiting = h.obs.waitDrain(1500, false);
  h.appendHeading('Committed — Still Loading');
  // Before FCP, coalesced drain still reports snapshot_viewport_complete: false.
  const beforeFcp = h.obs.drain(false, false);
  assert.equal(beforeFcp.snapshot_viewport_complete, false, 'before FCP, streaming loading page must not hand over');

  // Once Chrome fires FCP, paintObserver wakes waitDrain immediately and delivers both the heading op and snapshot_viewport_complete: true.
  h.fireFcp();
  const delta = await waiting;
  assert.equal(delta.snapshot_complete, false);
  assert.equal(delta.snapshot_viewport_complete, true, 'wakes on FCP with snapshot_viewport_complete: true');
  assert.ok(delta.ops.some(op => op.op === 'children'), 'heading DOM op rides in the handover packet');
});

test('Row 3080: coalesced DOM mutation does not flip snapshot_viewport_complete before the mutation drains', () => {
  const h = makeObserverHarness({ readyState: 'loading', paintEntries: [], cardCount: 0 });
  const snap = h.obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_viewport_complete, false);

  // Append heading (coalesced behind rAF), mark FCP in performance entries without waking, and drain with defer=true.
  h.appendHeading('Committed — Still Loading');
  h.paintEntries.push({ name: 'first-contentful-paint', startTime: 50 });
  const coalesced = h.obs.drain(false, false);
  assert.equal(coalesced.snapshot_viewport_complete, false, 'must not flip viewport_complete while heading is still undrained in records');

  // Once rAF fires (or forced drain runs), heading drains and snapshot_viewport_complete flips true in that same packet.
  h.flushRaf();
  const drained = h.obs.drain(false, true);
  assert.equal(drained.snapshot_viewport_complete, true);
  assert.ok(drained.ops.some(op => op.op === 'children'));
});

test('Row 3080: pending render-blocking stylesheet still holds snapshot_viewport_complete even after FCP', () => {
  const h = makeObserverHarness({
    readyState: 'loading',
    paintEntries: [{ name: 'first-contentful-paint', startTime: 25 }],
    blockingLink: true,
    cardCount: 1,
  });
  const snap = h.obs.snapshot([], { viewport_first: true });
  assert.equal(snap.blocking_sheets, true);
  assert.equal(snap.snapshot_viewport_complete, false, 'blocking stylesheet must still hold handover');

  // Once the blocking stylesheet loads, drain flips snapshot_viewport_complete to true even while readyState is still loading.
  h.linkNode.sheet = { cssRules: [], media: { mediaText: '' } };
  const delta = h.obs.drain(false, true);
  assert.equal(delta.snapshot_viewport_complete, true, 'once blocking stylesheet loads, painted streaming page hands over');
});

test('Row 3080: large streaming HTML mid-walk (continuation !== null) waits until walk catches up, and dispose disconnects paintObserver', () => {
  const h = makeObserverHarness({
    readyState: 'loading',
    paintEntries: [{ name: 'first-contentful-paint', startTime: 30 }],
    cardCount: 10500,
  });
  const snap = h.obs.snapshot([], { viewport_first: true });
  assert.equal(snap.snapshot_complete, false);
  assert.equal(snap.snapshot_viewport_complete, false, 'mid-walk streaming snapshot (continuation !== null) must not hand over half-serialized DOM');

  let sawComplete = false;
  for (let i = 0; i < 60; i++) {
    const d = h.obs.drain(false, true);
    if (d.snapshot_viewport_complete) { sawComplete = true; break; }
  }
  assert.equal(sawComplete, true, 'once streaming walk finishes, snapshot_viewport_complete flips true');

  h.obs.dispose();
  assert.ok(h.disconnected.paint >= 1, 'dispose disconnects paint PerformanceObserver');
});
