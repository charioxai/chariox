// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { inputHostTab } from './kernel-browser-input.mjs';

function createScrolledPageHarness({ heroOverflow = 'hidden', heroOverflowY = null, withFixedTopList = false, withMiddleList = false, withLeftSidebar = false } = {}) {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }

  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px',
  };

  let pageScrollY = 0;
  let topBarListScrollY = 0;
  let middleListScrollY = 0;
  let leftSidebarScrollY = 0;
  const revealedNodes = [];

  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'row-3095-lab',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible',
  };

  const allNodes = [];
  const makeNode = (tag, parent, rectFn, style = {}, extra = {}) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null,
      scrollLeft: 0, scrollTop: 0,
      get scrollWidth() { return extra.scrollWidth ?? rectFn().width; },
      get scrollHeight() { return extra.scrollHeight ?? rectFn().height; },
      clientLeft: 0, clientTop: 0,
      get clientWidth() { return rectFn().width; },
      get clientHeight() { return rectFn().height; },
      get offsetWidth() { return rectFn().width; },
      get offsetHeight() { return rectFn().height; },
      getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: (name) => name === 'id' && Boolean(extra.id),
      getRootNode: () => doc,
      getBoundingClientRect: () => {
        const r = rectFn();
        return { x: r.x, y: r.y, left: r.x, top: r.y, width: r.width, height: r.height, right: r.x + r.width, bottom: r.y + r.height };
      },
      scrollIntoView: () => { revealedNodes.push(extra.id ?? tag); pageScrollY = 0; },
      matches: extra.matches ?? (() => false),
      querySelectorAll: () => [],
      _style: { ...defaultStyle, ...style },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };

  const html = makeNode('html', null, () => ({ x: 0, y: -pageScrollY, width: 1066, height: 10000 }));
  const body = makeNode('body', html, () => ({ x: 0, y: -pageScrollY, width: 1066, height: 10000 }));
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  const heroWrap = makeNode(
    'section', body,
    () => ({ x: 0, y: 0 - pageScrollY, width: 1066, height: 600 }),
    { overflowX: heroOverflow, overflowY: heroOverflowY ?? heroOverflow },
    { id: 'heroWrap' },
  );
  const heroChild = makeNode(
    'div', heroWrap,
    () => ({ x: 100, y: 100 - pageScrollY, width: 866, height: 400 }),
    {},
    { id: 'heroChild' },
  );
  makeNode(
    'div', body,
    () => ({ x: 0, y: 600 - pageScrollY, width: 1066, height: 9400 }),
    {},
    { id: 'belowHero' },
  );

  if (withFixedTopList) {
    const topBar = makeNode(
      'header', body,
      () => ({ x: 0, y: 0, width: 1066, height: 80 }),
      { position: 'fixed', overflowX: 'hidden', overflowY: 'auto' },
      { id: 'topBarList', scrollHeight: 600 },
    );
    makeNode('div', topBar, () => ({ x: 0, y: -topBarListScrollY, width: 1066, height: 600 }), {}, { id: 'topBarItem' });
  }

  if (withMiddleList) {
    const midList = makeNode(
      'div', body,
      () => ({ x: 200, y: 200, width: 666, height: 300 }),
      { overflowX: 'hidden', overflowY: 'auto' },
      { id: 'middleList', scrollHeight: 2000 },
    );
    const midCard = makeNode(
      'div', midList,
      () => ({ x: 200, y: 200 - middleListScrollY, width: 666, height: 220 }),
      { overflowX: 'hidden', overflowY: 'hidden' },
      { id: 'middleCard' },
    );
    makeNode(
      'div', midCard,
      () => ({ x: 220, y: 240 - middleListScrollY, width: 600, height: 150 }),
      {},
      { id: 'middleItem' },
    );
  }

  if (withLeftSidebar) {
    const sidebar = makeNode(
      'aside', body,
      () => ({ x: 0, y: 100, width: 300, height: 400 }),
      { overflowX: 'hidden', overflowY: 'auto' },
      { id: 'leftSidebar', scrollHeight: 2400 },
    );
    makeNode(
      'div', sidebar,
      () => ({ x: 10, y: 120 - leftSidebarScrollY, width: 260, height: 120 }),
      {},
      { id: 'sidebarItem' },
    );
  }

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1066, innerHeight: 662,
    get scrollX() { return 0; },
    get scrollY() { return pageScrollY; },
    performance: { now: () => 1000 },
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const idByAttr = (id) => snap.nodes.find(n => n.attrs?.id === id)?.id;

  // Wire a real Mirror2 + inputHostTab pipeline against this live vm observer.
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
        if (withFixedTopList && params.y >= 0 && params.y < 80) {
          topBarListScrollY = Math.max(0, Math.min(520, topBarListScrollY + params.deltaY));
        } else if (withLeftSidebar && params.x >= 0 && params.x < 300 && params.y >= 100 && params.y < 500) {
          leftSidebarScrollY = Math.max(0, Math.min(2000, leftSidebarScrollY + params.deltaY));
        } else if (withMiddleList && params.x >= 200 && params.x < 866 && params.y >= 200 && params.y < 500) {
          middleListScrollY = Math.max(0, Math.min(3000, middleListScrollY + params.deltaY));
        } else {
          pageScrollY = Math.max(0, Math.min(9000, pageScrollY + params.deltaY));
        }
        return {};
      }
      if (method === 'Input.dispatchMouseEvent') return {};
      if (method === 'Runtime.evaluate') {
        const res = vm.runInContext(params.expression, ctx);
        return { result: { value: res } };
      }
      return {};
    },
  };
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' };
  const browser = {
    connection,
    committedPageDocument: () => ({ connection, sessionId: 'sess-1' }),
    currentPageFrame: () => ({ connection, sessionId: 'sess-1', frame: { loaderId: 'doc-1' } }),
    documentIdsByTarget: new Map([['target-1', 'doc-1']]),
    inputCapture: { run: async (_conn, _sid, fn) => await fn() },
  };
  const host = {
    generation: 1,
    protection: 'default',
    browser,
    pageSize: () => ({ width: 1066, height: 662 }),
  };
  const stream = {
    tab_id: 'tab-1',
    document_id: 'doc-1',
    policy: 'default',
    fallback: false,
    issued: 10,
    resetAt: 1,
    world: { connection, sessionId: 'sess-1', frame: { loaderId: 'doc-1' }, ref: '__charioxMirror2.get("s1")' },
    ownScrolls: new Map(),
    frameSlots: new Map(),
    identity: new Map(),
    attrSequence: new Map(),
  };
  const service = { host, require: () => stream };
  const mirror = new Mirror2(service);
  // Mirror2.evaluate runs expressions in our vm context and translates observer errors like production.
  mirror.evaluate = async (_world, expression) => {
    try {
      return vm.runInContext(expression, ctx);
    } catch (err) {
      const msg = String(err?.message || err);
      if (msg.includes('mirror2 offscreen node')) throw Object.assign(new Error('MP-11: mirror observation unavailable'), { mirrorReason: 'offscreen_node' });
      if (msg.includes('mirror2:stale_node')) throw Object.assign(new Error('MP-11: mirror observation unavailable'), { mirrorReason: 'stale_node' });
      throw err;
    }
  };

  const sendMirrorInput = async (action) => {
    await inputHostTab(
      browser,
      tab,
      { kind: 'mirror', subscription_id: 'sub-1', sequence: 10, action },
      {
        viewport: { width: 1066, height: 662 },
        documentCurrent: () => true,
        resolveMirror: (inp) => mirror.resolveInput(stream, tab, inp, 'owner'),
      },
    );
  };

  return {
    obs,
    idByAttr,
    sendMirrorInput,
    get pageScrollY() { return pageScrollY; },
    set pageScrollY(v) { pageScrollY = v; },
    get topBarListScrollY() { return topBarListScrollY; },
    get middleListScrollY() { return middleListScrollY; },
    get leftSidebarScrollY() { return leftSidebarScrollY; },
    set leftSidebarScrollY(v) { leftSidebarScrollY = v; },
    get stream() { return stream; },
    revealedNodes,
    dispose: () => obs.dispose(),
  };
}

test('Row 3095 (a): 40 fast wheel turns (100 px every 16 ms) with overflow:hidden hero scrolling above viewport deliver all 4000 px', async () => {
  const h = createScrolledPageHarness({ heroOverflow: 'hidden' });
  try {
    const heroId = h.idByAttr('heroChild');
    // Pointer rests in the middle of the page (533, 331) -> relative to heroChild (100, 100) is (433, 231).
    await h.sendMirrorInput({ kind: 'move', node_id: heroId, x: 433, y: 231 });

    // Simulate 40 wheel turns arriving in 640 ms (16 ms apart) while the page is busy and coalesces / lags behind scroll.
    const errors = [];
    for (let i = 0; i < 40; i++) {
      try {
        await h.sendMirrorInput({ kind: 'scroll', node_id: heroId, x: 433, y: 231, delta_x: 0, delta_y: 100 });
      } catch (e) {
        errors.push({ i, msg: String(e?.message || e) });
      }
    }
    assert.deepEqual(errors, [], `No wheel turns may fail with MD-2 pointer outside viewport: ${JSON.stringify(errors.slice(0, 3))}`);
    assert.equal(h.pageScrollY, 4000, 'All 40 turns x 100 px must arrive at scrollY=4000');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (b): scrolled-past wheel falls back to mouse position, not y=0, so fixed top bar scrolling list stays at 0 while page moves 4000 px', async () => {
  for (const heroOverflow of ['hidden', 'visible']) {
    const h = createScrolledPageHarness({ heroOverflow, withFixedTopList: true });
    try {
      const heroId = h.idByAttr('heroChild');
      await h.sendMirrorInput({ kind: 'move', node_id: heroId, x: 433, y: 231 });
      for (let i = 0; i < 40; i++) {
        await h.sendMirrorInput({ kind: 'scroll', node_id: heroId, x: 433, y: 231, delta_x: 0, delta_y: 100 });
      }
      assert.equal(h.pageScrollY, 4000, `heroOverflow=${heroOverflow}: page must scroll all 4000 px`);
      assert.equal(h.topBarListScrollY, 0, `heroOverflow=${heroOverflow}: fixed top bar scrolling list must not move when mouse is at y=331`);
    } finally {
      h.dispose();
    }
  }
});

test('Row 3095 (c): mouse over a scrollable list in the middle keeps scrolling that list even after its hit item scrolls past the list top', async () => {
  const h = createScrolledPageHarness({ withMiddleList: true });
  try {
    const itemId = h.idByAttr('middleItem');
    // middleItem starts at (220, 240); offset (313, 91) puts mouse at (533, 331) inside middleList [200..500].
    await h.sendMirrorInput({ kind: 'move', node_id: itemId, x: 313, y: 91 });
    for (let i = 0; i < 10; i++) {
      await h.sendMirrorInput({ kind: 'scroll', node_id: itemId, x: 313, y: 91, delta_x: 0, delta_y: 100 });
    }
    assert.equal(h.middleListScrollY, 1000, 'middle scrollable list must receive all 1000 px');
    assert.equal(h.pageScrollY, 0, 'outer page must not steal scroll while mouse is over the middle list');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (d): click aimed at an offscreen part still throws offscreen_node and reveals the target before clicking', async () => {
  const h = createScrolledPageHarness({ heroOverflow: 'hidden' });
  try {
    const heroId = h.idByAttr('heroChild');
    h.pageScrollY = 1200; // heroWrap [-1200, -600] is completely above viewport
    assert.throws(
      () => h.obs.point({ node_id: heroId, x: 433, y: 231 }),
      /mirror2 offscreen node/,
      'non-wheel point() must still report offscreen_node',
    );
    await h.sendMirrorInput({ kind: 'click', node_id: heroId, x: 433, y: 231 });
    assert.deepEqual(h.revealedNodes, ['heroChild'], 'resolveInput must still call reveal() for offscreen click');
    assert.equal(h.pageScrollY, 0, 'reveal() scrolled target back into view for the click');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (e): wheel aimed at a new target without a preceding move anchors at the new target rather than an older hover', async () => {
  const h = createScrolledPageHarness({ heroOverflow: 'hidden', withFixedTopList: true });
  try {
    const topBarId = h.idByAttr('topBarItem');
    const heroId = h.idByAttr('heroChild');
    // Older hover was over the fixed top bar (y=40).
    await h.sendMirrorInput({ kind: 'move', node_id: topBarId, x: 533, y: 40 });
    // Now wheel arrives directly on heroChild (y=331) without a move event.
    for (let i = 0; i < 40; i++) {
      await h.sendMirrorInput({ kind: 'scroll', node_id: heroId, x: 433, y: 231, delta_x: 0, delta_y: 100 });
    }
    assert.equal(h.pageScrollY, 4000, 'page must scroll all 4000 px anchored at heroChild (y=331)');
    assert.equal(h.topBarListScrollY, 0, 'stale top-bar hover must not hijack subsequent wheel turns');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (f): non-scrolling overflow-x:hidden wrapper (computed overflowY:auto, scrollHeight===clientHeight) does not clamp wheel onto fixed top bar', async () => {
  // CSS Overflow 3: overflow-x:hidden computes overflow-y:auto even with no vertical overflow.
  const h = createScrolledPageHarness({ heroOverflow: 'hidden', heroOverflowY: 'auto', withFixedTopList: true });
  try {
    const heroId = h.idByAttr('heroChild');
    await h.sendMirrorInput({ kind: 'move', node_id: heroId, x: 433, y: 231 });
    // Scroll 550 px so heroWrap [0..600] shrinks to [-550..50], leaving a 50 px sliver behind the 80 px fixed top bar.
    h.pageScrollY = 550;
    for (let i = 0; i < 10; i++) {
      await h.sendMirrorInput({ kind: 'scroll', node_id: heroId, x: 433, y: 231, delta_x: 0, delta_y: 100 });
    }
    assert.equal(h.pageScrollY, 1550, 'page must receive all 1000 px without clamping into the 50 px non-scrolling sliver');
    assert.equal(h.topBarListScrollY, 0, 'fixed top bar scrolling list must stay at 0');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (g): overflow-y:auto overflow-x:hidden left sidebar keeps scrolled-past wheel inside sidebar 2D box even when lastPointer X is in main column', async () => {
  const h = createScrolledPageHarness({ withLeftSidebar: true });
  try {
    const heroId = h.idByAttr('heroChild');
    const sidebarItemId = h.idByAttr('sidebarItem');
    // Earlier pointer rested in the main column (x=800, y=300).
    await h.sendMirrorInput({ kind: 'move', node_id: heroId, x: 700, y: 200 });
    // Direct wheel targets a sidebar item that already scrolled past the sidebar top.
    h.leftSidebarScrollY = 300;
    for (let i = 0; i < 10; i++) {
      await h.sendMirrorInput({ kind: 'scroll', node_id: sidebarItemId, x: 100, y: 50, delta_x: 0, delta_y: 100 });
    }
    assert.equal(h.leftSidebarScrollY, 1300, 'sidebar must receive all 1000 px (X clamped into [0..300))');
    assert.equal(h.pageScrollY, 0, 'main column at x=800 must not steal sidebar wheel');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (h): click clears lastWheelPoint so a prior wheel anchor does not linger after clicking elsewhere', async () => {
  const h = createScrolledPageHarness({ heroOverflow: 'hidden', withFixedTopList: true });
  try {
    const heroId = h.idByAttr('heroChild');
    const topBarId = h.idByAttr('topBarItem');
    await h.sendMirrorInput({ kind: 'scroll', node_id: heroId, x: 433, y: 231, delta_x: 0, delta_y: 100 });
    assert.ok(h.stream.lastWheelPoint, 'scroll sets lastWheelPoint');
    await h.sendMirrorInput({ kind: 'click', node_id: topBarId, x: 100, y: 40 });
    assert.equal(h.stream.lastWheelPoint, null, 'click must clear lastWheelPoint');
  } finally {
    h.dispose();
  }
});

test('Row 3095 (i): wheel over a clipped child inside a visible overflow:hidden or non-scrolling box stays inside that box, never landing on an unrelated scroller outside', () => {
  for (const cfg of [
    { label: 'overflow:hidden clipped below', box: { x: 20, y: 20, width: 260, height: 140 }, style: { overflowX: 'hidden', overflowY: 'hidden' }, scrollHeight: 372, child: { x: 40, y: 360, width: 140, height: 32 }, stale: { x: 50, y: 370 }, expectY: [20, 160] },
    { label: 'overflow:auto nothing to scroll clipped above', box: { x: 20, y: 200, width: 260, height: 140 }, style: { overflowX: 'auto', overflowY: 'auto' }, scrollHeight: 140, child: { x: 40, y: 60, width: 140, height: 32 }, stale: { x: 50, y: 90 }, expectY: [200, 340] },
    { label: 'overflow:clip clipped below', box: { x: 20, y: 20, width: 260, height: 140 }, style: { overflowX: 'clip', overflowY: 'clip' }, scrollHeight: 372, child: { x: 40, y: 360, width: 140, height: 32 }, stale: { x: 50, y: 370 }, expectY: [20, 160] },
  ]) {
    class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
    class FakePerformanceObserver { observe() {} disconnect() {} }
    const defaultStyle = {
      display: 'block', visibility: 'visible', opacity: '1', position: 'static',
      overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
      filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
      contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
      fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px',
    };
    const doc = {
      nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: cfg.label,
      baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
      styleSheets: [], adoptedStyleSheets: [],
      fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
      activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
      visibilityState: 'visible',
    };
    const allNodes = [];
    const makeNode = (tag, parent, rect, style = {}, extra = {}) => {
      const node = {
        nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
        attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
        validity: { customError: false }, validationMessage: '',
        parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
        ownerDocument: doc, isConnected: true, assignedSlot: null,
        scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: extra.scrollHeight ?? rect.height,
        clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
        offsetWidth: rect.width, offsetHeight: rect.height,
        getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
        hasAttribute: (name) => name === 'id' && Boolean(extra.id),
        getRootNode: () => doc,
        getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
        matches: () => false, querySelectorAll: () => [], _style: { ...defaultStyle, ...style },
      };
      if (parent) { parent.childNodes.push(node); parent.children.push(node); }
      allNodes.push(node);
      return node;
    };
    const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
    const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
    doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
    doc.getElementsByTagName = () => allNodes;
    const box = makeNode('div', body, cfg.box, cfg.style, { id: 'clipBox', scrollHeight: cfg.scrollHeight });
    makeNode('button', box, cfg.child, {}, { id: 'clippedBtn' });
    const win = {
      document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
      AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
      devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
      getComputedStyle: (el) => el._style ?? defaultStyle,
      addEventListener() {}, removeEventListener() {},
      setTimeout, clearTimeout, requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
      performance: { now: () => 0 },
    };
    win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
    vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
    const obs = win.__charioxMirror2.get('s-clip');
    try {
      const snap = obs.snapshot([]);
      const btnId = snap.nodes.find(n => n.attrs?.id === 'clippedBtn')?.id;
      assert.ok(btnId, `${cfg.label}: button present`);
      const noFb = obs.point({ node_id: btnId, x: 10, y: 10, wheel: true });
      assert.ok(noFb.y >= cfg.expectY[0] && noFb.y < cfg.expectY[1], `${cfg.label} (no fallback): expected y in [${cfg.expectY[0]}, ${cfg.expectY[1]}), got ${noFb.y}`);
      const staleFb = obs.point({ node_id: btnId, x: 10, y: 10, wheel: true, fallback: cfg.stale, preferFallback: false });
      assert.ok(staleFb.y >= cfg.expectY[0] && staleFb.y < cfg.expectY[1], `${cfg.label} (stale fallback): expected y in [${cfg.expectY[0]}, ${cfg.expectY[1]}), got ${staleFb.y}`);
    } finally {
      obs.dispose();
    }
  }
});

test('Row 3095 (j): nested clipping boxes let the visible outer box win when an inner box or inner scroll pane slid outside it', () => {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px',
  };
  const runNested = ({ outer, outerStyle, inner, innerStyle, innerScroll, target }) => {
    const doc = {
      nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'nested-clip',
      baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
      styleSheets: [], adoptedStyleSheets: [],
      fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
      activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
      visibilityState: 'visible',
    };
    const allNodes = [];
    const makeNode = (tag, parent, rect, style = {}, extra = {}) => {
      const node = {
        nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
        attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
        validity: { customError: false }, validationMessage: '',
        parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
        ownerDocument: doc, isConnected: true, assignedSlot: null,
        scrollLeft: 0, scrollTop: 0,
        scrollWidth: extra.scrollWidth ?? rect.width, scrollHeight: extra.scrollHeight ?? rect.height,
        clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
        offsetWidth: rect.width, offsetHeight: rect.height,
        getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
        hasAttribute: (name) => name === 'id' && Boolean(extra.id),
        getRootNode: () => doc,
        getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
        matches: () => false, querySelectorAll: () => [], _style: { ...defaultStyle, ...style },
      };
      if (parent) { parent.childNodes.push(node); parent.children.push(node); }
      allNodes.push(node);
      return node;
    };
    const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
    const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
    doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
    doc.getElementsByTagName = () => allNodes;
    const o = makeNode('div', body, outer, outerStyle, { id: 'outer' });
    const i = makeNode('div', o, inner, innerStyle, { id: 'inner', ...innerScroll });
    makeNode('button', i, target, {}, { id: 'target' });
    const win = {
      document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
      AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
      devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
      getComputedStyle: (el) => el._style ?? defaultStyle,
      addEventListener() {}, removeEventListener() {},
      setTimeout, clearTimeout, requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
      performance: { now: () => 0 },
    };
    win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
    vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
    const obs = win.__charioxMirror2.get('s-nested');
    const snap = obs.snapshot([]);
    const id = snap.nodes.find(n => n.attrs?.id === 'target')?.id;
    return { obs, id };
  };

  // Case A: outer overflow:hidden [20, 160), inner overflow:hidden moved to [300, 400), target at y=360, no fallback -> y in [20, 160)
  const a = runNested({
    outer: { x: 20, y: 20, width: 260, height: 140 },
    outerStyle: { overflowX: 'hidden', overflowY: 'hidden' },
    inner: { x: 20, y: 300, width: 260, height: 100 },
    innerStyle: { overflowX: 'hidden', overflowY: 'hidden' },
    innerScroll: {},
    target: { x: 40, y: 360, width: 140, height: 32 },
  });
  try {
    assert.throws(() => a.obs.point({ node_id: a.id, x: 10, y: 10 }), /mirror2 offscreen node/);
    const ptA = a.obs.point({ node_id: a.id, x: 10, y: 10, wheel: true });
    assert.ok(ptA.y >= 20 && ptA.y < 160, `Case A: expected y in [20, 160), got ${ptA.y}`);
  } finally {
    a.obs.dispose();
  }

  // Case B (fully out): outer overflow:hidden x [20, 280), inner scrollable panel slid to x [300, 560), mouse at x=100/400 with preferFallback -> x in [20, 280)
  const b = runNested({
    outer: { x: 20, y: 20, width: 260, height: 300 },
    outerStyle: { overflowX: 'hidden', overflowY: 'hidden' },
    inner: { x: 300, y: 20, width: 260, height: 300 },
    innerStyle: { overflowX: 'auto', overflowY: 'auto' },
    innerScroll: { scrollWidth: 600, scrollHeight: 900 },
    target: { x: 320, y: 60, width: 140, height: 32 },
  });
  try {
    assert.throws(() => b.obs.point({ node_id: b.id, x: 10, y: 10 }), /mirror2 offscreen node/);
    const ptB = b.obs.point({ node_id: b.id, x: 10, y: 10, wheel: true, fallback: { x: 100, y: 100 }, preferFallback: true });
    assert.ok(ptB.x >= 20 && ptB.x < 280, `Case B (mouse x=100): expected x in [20, 280), got ${ptB.x}`);
    const ptB2 = b.obs.point({ node_id: b.id, x: 10, y: 10, wheel: true, fallback: { x: 400, y: 100 }, preferFallback: true });
    assert.ok(ptB2.x >= 20 && ptB2.x < 280, `Case B (mouse x=400): expected x in [20, 280), got ${ptB2.x}`);
  } finally {
    b.obs.dispose();
  }

  // Case B-half (half out): outer overflow:hidden x [20, 280), inner scrollable panel half-slid to x [160, 420), target clipped at x=320 -> x in [160, 280)
  const bh = runNested({
    outer: { x: 20, y: 20, width: 260, height: 300 },
    outerStyle: { overflowX: 'hidden', overflowY: 'hidden' },
    inner: { x: 160, y: 20, width: 260, height: 300 },
    innerStyle: { overflowX: 'auto', overflowY: 'auto' },
    innerScroll: { scrollWidth: 600, scrollHeight: 900 },
    target: { x: 320, y: 60, width: 140, height: 32 },
  });
  try {
    assert.throws(() => bh.obs.point({ node_id: bh.id, x: 10, y: 10 }), /mirror2 offscreen node/);
    const ptBh1 = bh.obs.point({ node_id: bh.id, x: 10, y: 10, wheel: true, fallback: { x: 100, y: 100 }, preferFallback: true });
    assert.ok(ptBh1.x >= 160 && ptBh1.x < 280, `Case B-half (mouse x=100): expected x in [160, 280), got ${ptBh1.x}`);
    const ptBh2 = bh.obs.point({ node_id: bh.id, x: 10, y: 10, wheel: true, fallback: { x: 400, y: 100 }, preferFallback: true });
    assert.ok(ptBh2.x >= 160 && ptBh2.x < 280, `Case B-half (mouse x=400): expected x in [160, 280), got ${ptBh2.x}`);
    const ptBhNoFb = bh.obs.point({ node_id: bh.id, x: 10, y: 10, wheel: true });
    assert.ok(ptBhNoFb.x >= 160 && ptBhNoFb.x < 280, `Case B-half (no fallback): expected x in [160, 280), got ${ptBhNoFb.x}`);
  } finally {
    bh.obs.dispose();
  }
});
