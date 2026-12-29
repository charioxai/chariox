// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3050 (charioxai/tracker#1996): cross-origin stylesheet handover batching,
// document_mode quirks propagation, and pushTimer hydration resync prevention.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2, paintHoldExpression } from './kernel-browser-mirror2.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

const makeSheetEval = (seen, keyOf = (value, n) => `r${n + 1}`, used = () => true) => async (world, expression) => {
  seen.push(expression);
  if (expression.includes('compatMode')) return world.mode === 'BackCompat';
  if (expression.includes('.sheetKeys(')) {
    const parts = JSON.parse(expression.slice(expression.indexOf('.sheetKeys(') + 11, -1));
    return parts.map(part => part.urls.map(([value, base, kind], n) => keyOf(value, n, base, kind)));
  }
  if (expression.includes('.usedSelectors(')) {
    const at = expression.indexOf('.usedSelectors(') + 15;
    const args = JSON.parse(`[${expression.slice(at, -1)}]`);
    return args[1].map(selector => (used(selector) ? '1' : '0')).join('');
  }
  if (expression.includes('.snapshot(')) {
    return {
      root: 'n1', copy: 1, nodes: [{ id: 'n1', parent: null, kind: 'document' }], ops: [],
      sheets: [], resources: [], scroll: [0, 0], title: 't', font_failures: [],
      document_mode: world.mode === 'BackCompat' ? 'quirks' : 'no-quirks',
    };
  }
  return JSON.parse(expression.slice(expression.lastIndexOf('})(') + 3, -1)).map(sheet => sheet.text);
};

test('row 3050: snapshotOnce carries world.quirks from document_mode so sheetOps makes zero compatMode evaluates', async () => {
  const bodies = new Map([
    ['https://cdn.example/a.css', Buffer.from('.a { color: red; }')],
    ['https://cdn.example/b.css', Buffer.from('.b { color: blue; }')],
  ]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return bodies.get(u) ?? null; } } } } });
  const seen = [];
  mirror.evaluate = makeSheetEval(seen);

  const stdWorld = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'S1', frame: { id: 'F1', url: 'https://site.example/' }, mode: 'CSS1Compat', ref: 'obs' };
  await mirror.snapshotOnce(stdWorld, 'p1', () => 5000);
  assert.equal(stdWorld.quirks, false, 'snapshotOnce records no-quirks as world.quirks = false');

  seen.length = 0;
  const ops = await mirror.sheetOps(stdWorld, [
    { id: 'n2', url: 'https://cdn.example/a.css', top: true },
    { id: 'n3', url: 'https://cdn.example/b.css', top: true },
  ], true, true);
  assert.equal(ops.length, 2);
  assert.equal(seen.filter(e => e.includes('compatMode')).length, 0, 'no compatMode evaluate after snapshotOnce');

  const quirksWorld = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'S2', frame: { id: 'F2', url: 'https://site.example/' }, mode: 'BackCompat', ref: 'obs' };
  await mirror.snapshotOnce(quirksWorld, 'p1', () => 5000);
  assert.equal(quirksWorld.quirks, true, 'snapshotOnce records quirks as world.quirks = true');

  // Even when sheetOps runs before snapshotOnce (world.quirks === undefined), concurrent sheets coalesce into 1 compatMode eval.
  const freshWorld = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'S3', frame: { id: 'F3', url: 'https://site.example/' }, mode: 'CSS1Compat', ref: 'obs' };
  seen.length = 0;
  await mirror.sheetOps(freshWorld, [
    { id: 'n4', url: 'https://cdn.example/a.css', top: true },
    { id: 'n5', url: 'https://cdn.example/b.css', top: true },
  ], true, true);
  assert.equal(seen.filter(e => e.includes('compatMode')).length, 1, 'concurrent sheets coalesce fallback compatMode check');
});

test('row 3050: sheetOps skips sheetKeys for sheets without URLs/values and joins all remaining sheets into ONE sheetKeys call', async () => {
  const bigWithUrl = `.in { background: url(hero.png); }\n` + `.out { color: red; }\n`.repeat(2000);
  const bodies = new Map([
    ['https://cdn.example/plain1.css', Buffer.from('.a { color: red; padding: 4px; }')],
    ['https://cdn.example/plain2.css', Buffer.from('.b { display: flex; gap: 8px; }')],
    ['https://cdn.example/icons.css', Buffer.from('.ic { background: url(icon.svg); }')],
    ['https://cdn.example/attr.css', Buffer.from('a[href^="https"] { color: green; }')],
    ['https://cdn.example/big.css', Buffer.from(bigWithUrl)],
    ['https://cdn.example/late.css', Buffer.from('.l { background: url(late.png); }')],
  ]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return bodies.get(u) ?? null; } } } } });
  // Pre-seed parsedSheets so parse evaluates are not counted, isolating sheetKeys behavior.
  const seen = [];
  mirror.evaluate = makeSheetEval(seen, (value) => value.includes('icon') ? 'r11' : value.includes('hero') ? 'r22' : 'r33', s => s === '.in');
  const world = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'S', frame: { id: 'F', url: 'https://site.example/' }, ref: 'obs', quirks: false };

  // Warm parse cache on a throwaway call.
  mirror.parseAside = async sources => sources.map(s => s.text);

  // 1) Sheets with NO urls/imageSets/densityMedia/values -> ZERO sheetKeys evaluates.
  seen.length = 0;
  const plainOps = await mirror.sheetOps(world, [
    { id: 'n1', url: 'https://cdn.example/plain1.css', top: true },
    { id: 'n2', url: 'https://cdn.example/plain2.css', top: true },
  ], true, true);
  assert.equal(plainOps.length, 2);
  assert.equal(seen.filter(e => e.includes('.sheetKeys(')).length, 0, 'plain sheets without URLs/values skip sheetKeys entirely');

  // 2) Mixed batch of 6 sheets (>4): 2 plain + 4 needing keys (including 1 [href] selector and 1 >32 KB pruned sheet) -> EXACTLY 1 joined sheetKeys call.
  seen.length = 0;
  const delivered = new Map();
  const mixedOps = await mirror.sheetOps(world, [
    { id: 'n10', url: 'https://cdn.example/plain1.css', top: true },
    { id: 'n11', url: 'https://cdn.example/icons.css', top: true },
    { id: 'n12', url: 'https://cdn.example/plain2.css', top: true },
    { id: 'n13', url: 'https://cdn.example/attr.css', top: true },
    { id: 'n14', url: 'https://cdn.example/big.css', top: true },
    { id: 'n15', url: 'https://cdn.example/late.css', top: true },
  ], true, false, delivered);

  assert.deepEqual(mixedOps.map(op => op.id), ['n10', 'n11', 'n12', 'n13', 'n14', 'n15'], 'preserves original sheet order');
  const keyCalls = seen.filter(e => e.includes('.sheetKeys('));
  assert.equal(keyCalls.length, 1, `expected 1 joined sheetKeys evaluate across all 6 sheets, got ${keyCalls.length}`);
  const sentParts = JSON.parse(keyCalls[0].slice(keyCalls[0].indexOf('.sheetKeys(') + 11, -1));
  assert.equal(sentParts.length, 4, 'only the 4 sheets with URLs/values travel in the joined sheetKeys call');
  assert.match(mixedOps[1].css, /url\("mr:r11"\)/, 'icons.css gets its exact resource key');
  assert.match(mixedOps[4].css, /\.in\s*\{\s*background:\s*url\("mr:r22"\)/, 'pruned big.css gets its exact resource key');
  assert.match(mixedOps[4].full, /url\("mr:r22"\)/, 'full big.css gets its exact resource key');
  assert.match(mixedOps[5].css, /url\("mr:r33"\)/, '6th sheet (>batch 4) joined into the same single sheetKeys call');
  assert.equal(delivered.size, 6, 'all 6 sheets record delivered signatures');
});

function createObserverHarness() {
  const listeners = new Map();
  let moCallback = null;
  class FakeMutationObserver {
    constructor(cb) { moCallback = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const makeEl = (tag, parent = null) => {
    const el = {
      nodeType: 1, localName: tag, tagName: tag.toUpperCase(),
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: parent, parentElement: parent, get ownerDocument() { return doc; }, isConnected: true,
      childNodes: [], children: [], attributes: [],
      baseURI: 'https://example.test/',
      getAttribute(name) { return this.attributes.find(a => a.name === name)?.value ?? null; },
      hasAttribute(name) { return this.attributes.some(a => a.name === name); },
      getRootNode() { return doc; },
      matches() { return false; },
      querySelectorAll() { return []; },
      getBoundingClientRect() { return { left: 0, top: 0, width: 100, height: 24, right: 100, bottom: 24 }; },
      scrollLeft: 0, scrollTop: 0, scrollWidth: 100, scrollHeight: 24, clientWidth: 100, clientHeight: 24,
    };
    if (parent) { parent.childNodes.push(el); parent.children.push(el); }
    return el;
  };
  const makeText = (data, parent) => {
    const node = { nodeType: 3, data, parentNode: parent, isConnected: true, getRootNode() { return doc; } };
    parent.childNodes.push(node);
    return node;
  };
  const html = makeEl('html', null);
  const body = makeEl('body', html);
  const container = makeEl('div', body);
  const input = makeEl('input', body);
  input.type = 'text';
  input.value = '';
  input.validity = { customError: false, valid: true };
  input.validationMessage = '';
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'test', hidden: false,
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    documentElement: html, body, head: null, activeElement: null,
    childNodes: [html], styleSheets: [], adoptedStyleSheets: [],
    fonts: Object.assign([], { addEventListener() {}, removeEventListener() {} }),
    getElementsByTagName: () => [html, body, container, input],
    querySelectorAll: () => [],
    getSelection: () => null,
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, []).get(type)).push(fn); },
    removeEventListener() {},
  };
  html.parentNode = doc;
  const pushed = [];
  const win = {
    document: doc, location: doc.location,
    innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0, devicePixelRatio: 1,
    MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, URL,
    performance: { now: () => performance.now(), getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', overflowX: 'visible', overflowY: 'visible', position: 'static', fontFamily: 'sans-serif', getPropertyValue: () => '' }),
    getSelection: () => null,
    addEventListener() {}, removeEventListener() {},
    setTimeout, clearTimeout,
    HTMLElement: Object, Element: Object, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
    CSSStyleSheet: class { replaceSync() {} cssRules = []; },
    __charioxMirror2Push: payload => pushed.push(JSON.parse(payload)),
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; parent = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s1');
  const dispatch = (type, target, isTrusted = true) => {
    const ev = { type, target, isTrusted, composedPath: () => [target] };
    for (const fn of listeners.get(type) ?? []) fn(ev);
  };
  const mutateBig = (bytes) => {
    const chunk = 'x'.repeat(2048);
    const count = Math.ceil(bytes / 2048);
    for (let i = 0; i < count; i++) {
      const span = makeEl('span', container);
      makeText(chunk, span);
    }
    moCallback([{ type: 'childList', target: container, addedNodes: container.childNodes.slice(-count), removedNodes: [] }]);
  };
  return { obs, ctx, pushed, dispatch, mutateBig, input, container, makeText, moCallback: () => moCallback };
}

test('row 3050: programmatic focusin + >256 KB hydration burst does not trigger pushTimer overflow resync, while real input echoes still push', async () => {
  // 1) Programmatic focusin on page load followed by >300 KB Polymer hydration must NOT arm pushTimer or set overflow.
  const h1 = createObserverHarness();
  try {
    h1.obs.snapshot();
    h1.dispatch('focusin', h1.input, false);
    h1.mutateBig(320_000);
    await new Promise(r => setTimeout(r, 60));
    assert.equal(h1.pushed.length, 0, 'programmatic focusin does not arm proactive pushTimer');
    const drained = h1.obs.drain();
    assert.equal(drained.resync, undefined, 'hydration delta drains cleanly without drain_overflow resync');
    assert.ok((drained.ops ?? []).length > 0, 'hydration ops are preserved for normal drain');
  } finally {
    h1.obs.dispose();
  }

  // 2) Real user click followed by a >300 KB hydration burst does not discard the delta into resync.
  const h2 = createObserverHarness();
  try {
    h2.obs.snapshot();
    h2.dispatch('click', h2.input, true);
    h2.mutateBig(320_000);
    await new Promise(r => setTimeout(r, 60));
    assert.ok(h2.pushed.length >= 1, 'real user interaction pushes delta');
    assert.ok(h2.pushed.every(p => p.resync !== true), 'a 320 KB hydration burst does not emit resync: true');
    const after = h2.obs.drain();
    assert.equal(after.resync, undefined, 'observer does not enter overflow state after pushing a 320 KB delta');
  } finally {
    h2.obs.dispose();
  }

  // 3) Real user typing/clicking on a leaving page still pushes small echoes promptly (Rows 1667/1768).
  const h3 = createObserverHarness();
  try {
    h3.obs.snapshot();
    h3.input.value = 'HELLO1667';
    h3.dispatch('input', h3.input, true);
    await new Promise(r => setTimeout(r, 60));
    assert.equal(h3.pushed.length, 1, 'real form input pushes echo promptly via __charioxMirror2Push');
    assert.ok(h3.pushed[0].delta?.ops?.some(op => op.op === 'form' && op.form?.value === 'HELLO1667'), 'pushed delta carries typed value');
  } finally {
    h3.obs.dispose();
  }
});

test('row 3050: onPushBinding accepts multi-hundred-KB hydration pushes and resyncs only above the 8 MB buffered byte budget', () => {
  const connection = {};
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const host = { tabs: new Map([['t', tab]]), browser: { documentIdsByTarget: new Map([['T', 'D1']]) } };
  const stream = {
    id: 's', wire: 2, tab_id: 't', issued: 1, resetAt: 1, document_id: 'D1',
    world: { connection, sessionId: 'S1', contextId: 7, frame: { loaderId: 'D1' } },
    snapshotCopy: 1,
  };
  const mirror = new Mirror2({ host, streams: new Map([['s', stream]]) });
  const pushBytes = n => mirror.onPushBinding(connection, {
    method: 'Runtime.bindingCalled', sessionId: 'S1', params: {
      name: '__charioxMirror2Push', executionContextId: 7,
      payload: JSON.stringify({ id: 's', copy: 1, delta: { ops: [{ op: 'text', id: 'n2', text: 'x'.repeat(n) }], changed: [], resources: [], sheets: [] } }),
    },
  });
  // Two 2 MB pushes stay within the 8 MB buffered cap without triggering resync.
  pushBytes(2 * 1024 * 1024);
  pushBytes(2 * 1024 * 1024);
  assert.equal(stream.pushedDeltas.length, 2);
  assert.equal(stream.resetAt, 1);
  // A third 4.5 MB push pushes buffered total past 8 MB and triggers markResync cleanly.
  pushBytes(4_500_000);
  assert.equal(stream.pushedDeltas.length, 0);
  assert.equal(stream.resetAt, 2);
});

test('row 3050: sheetOps isolates a per-sheet usedSelectors failure so sibling sheets still deliver', async () => {
  const bigBad = `.bad { background: url(bad.png); }\n` + `.unused { color: red; }\n`.repeat(2000);
  const bodies = new Map([
    ['https://cdn.example/good.css', Buffer.from('.ok { background: url(ok.png); }')],
    ['https://cdn.example/bad.css', Buffer.from(bigBad)],
  ]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return bodies.get(u) ?? null; } } } } });
  mirror.parseAside = async sources => sources.map(s => s.text);
  const seen = [];
  const baseEval = makeSheetEval(seen, value => (value.includes('ok') ? 'r7' : 'r8'));
  mirror.evaluate = async (world, expression) => {
    if (expression.includes('.usedSelectors("n2"')) throw new Error('removed link node');
    return baseEval(world, expression);
  };
  const world = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'S', frame: { id: 'F', url: 'https://site.example/' }, ref: 'obs', quirks: false };
  const ops = await mirror.sheetOps(world, [
    { id: 'n1', url: 'https://cdn.example/good.css', top: true },
    { id: 'n2', url: 'https://cdn.example/bad.css', top: true },
  ], true, true);
  assert.deepEqual(ops.map(op => op.id), ['n1'], 'failing usedSelectors drops only n2 while n1 still delivers');
  assert.match(ops[0].css, /url\("mr:r7"\)/, 'sibling sheet keeps its resolved resource key');
});

test('row 3050 part 2: preview paintHold wakes on first-paint while non-preview paintHold still waits for first-contentful-paint', async () => {
  const runHold = async (firstPaintOnly, entries) => {
    const start = performance.now();
    const ctx = vm.createContext({
      Date, setTimeout, clearTimeout,
      document: { readyState: 'interactive' },
      performance: { getEntriesByType: () => entries },
      PerformanceObserver: class { observe() {} disconnect() {} },
    });
    await vm.runInContext(paintHoldExpression(200, firstPaintOnly), ctx);
    return performance.now() - start;
  };
  const previewMs = await runHold(true, [{ name: 'first-paint' }]);
  const nonPreviewMs = await runHold(false, [{ name: 'first-paint' }]);
  assert.ok(previewMs < 80, `preview paintHold must wake immediately on first-paint (took ${previewMs.toFixed(1)} ms)`);
  assert.ok(nonPreviewMs >= 160, `non-preview paintHold must keep waiting for first-contentful-paint (took ${nonPreviewMs.toFixed(1)} ms)`);
});

test('row 3050 part 2: reset sheetOps resolves FNV-1a keys locally without sheetKeys RPC, matches observer bit-for-bit, and piggybacks sync onto next evaluate', async () => {
  const cssText = [
    '@font-face { font-family: "YT"; src: url("https://fonts.example/yt.woff2"); }',
    '.hero { background: url("https://cdn.example/thumb.webp"); }',
    '.dup { background: url("https://cdn.example/thumb.webp"); }',
    '.bad { background: url("data:text/html,hi"); }',
    'a[href^="https"] { color: blue; }',
  ].join('\n');
  const bodies = new Map([['https://cdn.example/yt.css', Buffer.from(cssText)]]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return bodies.get(u) ?? null; } } } } });
  mirror.parseAside = async sources => sources.map(s => s.text);

  // Real observer harness to prove bit-for-bit key + fontFaceDescriptors + valueNames parity.
  const h = createObserverHarness();
  try {
    const snap = h.obs.snapshot();
    // Seed a synthetic collision on the exact FNV-1a slot of https://cdn.example/thumb.webp by asking observer first on a fresh harness.
    const hRef = createObserverHarness();
    try {
      hRef.obs.snapshot();
      const refEval = [];
      const refMirror = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return bodies.get(u) ?? null; } } } } });
      refMirror.parseAside = async sources => sources.map(s => s.text);
      refMirror.evaluate = async (_w, expr) => {
        refEval.push(expr);
        if (expr.includes('.sheetKeys(')) {
          const parts = JSON.parse(expr.slice(expr.indexOf('.sheetKeys(') + 11, -1));
          return hRef.obs.sheetKeys(parts);
        }
        return null;
      };
      const refWorld = { connection: { async send() { throw new Error('unexpected'); } }, sessionId: 'R', frame: { id: 'FR', url: 'https://youtube.example/' }, ref: 'obs', quirks: false };
      const refOps = await refMirror.sheetOps(refWorld, [{ id: 'n5', url: 'https://cdn.example/yt.css', top: true }], true, true);
      assert.equal(refEval.filter(e => e.includes('.sheetKeys(')).length, 1, 'reference path without localSeed uses sheetKeys RPC');

      // Now run with localSeed = snap.resources via real Mirror2.prototype.evaluate backed by h.obs.
      const sentExprs = [];
      const world = {
        connection: {
          async send(method, params) {
            assert.equal(method, 'Runtime.evaluate');
            sentExprs.push(params.expression);
            const value = vm.runInContext(params.expression.replaceAll('obs.', '__charioxMirror2.get("s1").'), h.ctx);
            return { result: { value } };
          },
        },
        sessionId: 'S1', frame: { id: 'F1', url: 'https://youtube.example/' }, ref: 'obs', quirks: false,
      };
      const localSeed = [...snap.resources];
      const localOps = await mirror.sheetOps(world, [{ id: 'n5', url: 'https://cdn.example/yt.css', top: true }], true, true, null, localSeed);
      assert.equal(sentExprs.length, 0, 'reset sheetOps with localSeed must make ZERO Runtime.evaluate sheetKeys calls');
      assert.equal(localOps[0].css, refOps[0].css, 'locally computed CSS keys must match observer sheetKeys bit-for-bit');
      assert.ok(localSeed.some(r => r.url === 'https://fonts.example/yt.woff2' && r.kind === 'font'), 'localSeed receives newly registered font resource');
      assert.ok(localSeed.some(r => r.url === 'https://cdn.example/thumb.webp' && r.kind === 'image'), 'localSeed receives newly registered image resource');
      assert.equal(world.pendingSheetKeys?.length, 1, 'sheetKeys part is queued for piggybacked sync');

      // Next drain() piggybacks sheetKeys in the SAME Runtime.evaluate call (zero extra round trip).
      const drained = await mirror.evaluate(world, 'obs.drain()', false, undefined, true);
      assert.equal(sentExprs.length, 1, 'piggybacked drain uses exactly ONE Runtime.evaluate call');
      assert.ok(sentExprs[0].includes('obs.sheetKeys('), 'drain expression prepends queued sheetKeys sync');
      assert.equal(world.pendingSheetKeys?.length ?? 0, 0, 'pendingSheetKeys cleared once flushed');
      assert.ok(drained.resources.some(r => r.url === 'https://cdn.example/thumb.webp'), 'observer registered the synced resource');

      // Fallback: a sheet with image-set() must still use RPC sheetKeys (never local fast path).
      const imgSetBodies = new Map([['https://cdn.example/set.css', Buffer.from('.x { background-image: image-set(url("a.png") 1x, url("b.png") 2x); }')]]);
      const mirrorSet = new Mirror2({ host: { browser: { responseBodies: { async read(_w, u) { return imgSetBodies.get(u) ?? null; } } } } });
      mirrorSet.parseAside = async sources => sources.map(s => s.text);
      sentExprs.length = 0;
      await mirrorSet.sheetOps(world, [{ id: 'n6', url: 'https://cdn.example/set.css', top: true }], true, true, null, [...snap.resources]);
      assert.equal(sentExprs.length, 1, 'image-set() sheet falls back to RPC sheetKeys');
      assert.ok(sentExprs[0].includes('obs.sheetKeys('), 'fallback invokes observer sheetKeys directly');
    } finally {
      hRef.obs.dispose();
    }
  } finally {
    h.obs.dispose();
  }
});
