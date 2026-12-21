import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

test('observer point/clip honors CSS containing blocks, top-layer popovers/modals, and per-axis overflow clip', () => {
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

  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'clip-lab',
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
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: (name) => name === 'id' && Boolean(extra.id),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      matches: extra.matches ?? (() => false),
      querySelectorAll: () => [],
      _style: { ...defaultStyle, ...style },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };

  const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
  const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  // 1. position: fixed inside static overflow:hidden wrapper -> escapes clip
  const fixedWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden' });
  const fixedBtn = makeNode('button', fixedWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'fixed' }, { id: 'fixedBtn' });

  // 2. position: fixed inside transformed overflow:hidden wrapper -> trapped by transform containing block
  const transWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden', transform: 'matrix(1, 0, 0, 1, 0, 0)' });
  const trappedFixedBtn = makeNode('button', transWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'fixed' }, { id: 'trappedFixedBtn' });

  // 3. position: absolute escaping static overflow:hidden wrapper -> escapes clip
  const staticWrap = makeNode('div', body, { x: 20, y: 100, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden' });
  const escapedAbsBtn = makeNode('button', staticWrap, { x: 320, y: 120, width: 100, height: 30 }, { position: 'absolute' }, { id: 'escapedAbsBtn' });

  // 4. position: absolute inside position:relative overflow:hidden wrapper -> clipped
  const relWrap = makeNode('div', body, { x: 20, y: 100, width: 200, height: 60 }, { position: 'relative', overflowX: 'hidden', overflowY: 'hidden' });
  const clippedAbsBtn = makeNode('button', relWrap, { x: 320, y: 120, width: 100, height: 30 }, { position: 'absolute' }, { id: 'clippedAbsBtn' });

  // 5. Top-layer :popover-open (position: absolute) inside position:relative overflow:hidden wrapper -> escapes clip
  const popWrap = makeNode('div', body, { x: 20, y: 180, width: 200, height: 60 }, { position: 'relative', overflowX: 'hidden', overflowY: 'hidden' });
  const popBox = makeNode('div', popWrap, { x: 320, y: 200, width: 140, height: 40 }, { position: 'absolute' }, { matches: (sel) => sel.includes(':popover-open') });
  const popBtn = makeNode('button', popBox, { x: 320, y: 200, width: 120, height: 30 }, {}, { id: 'popBtn' });

  // 5b. position:fixed descendant inside an ordinary open popover under a transformed overflow:hidden wrapper -> escapes via top-layer boundary
  const transPopWrap = makeNode('div', body, { x: 20, y: 180, width: 100, height: 100 }, { overflowX: 'hidden', overflowY: 'hidden', transform: 'matrix(1, 0, 0, 1, 0, 0)' });
  const transPopBox = makeNode('div', transPopWrap, { x: 280, y: 190, width: 140, height: 40 }, { position: 'fixed' }, { matches: (sel) => sel.includes(':popover-open') });
  const transPopFixedBtn = makeNode('button', transPopBox, { x: 300, y: 200, width: 100, height: 30 }, { position: 'fixed' }, { id: 'transPopFixedBtn' });

  // 6. Single-axis overflow-x:clip; overflow-y:visible -> vertical overflow passes, horizontal overflow clips
  const clipXWrap = makeNode('div', body, { x: 20, y: 260, width: 200, height: 60 }, { overflowX: 'clip', overflowY: 'visible' });
  const overflowYBtn = makeNode('button', clipXWrap, { x: 40, y: 360, width: 100, height: 30 }, {}, { id: 'overflowYBtn' });
  const overflowXBtn = makeNode('button', clipXWrap, { x: 260, y: 270, width: 100, height: 30 }, {}, { id: 'overflowXBtn' });

  // 7. Genuine in-flow child clipped outside overflow:hidden wrapper -> clipped
  const flowClippedBtn = makeNode('button', staticWrap, { x: 40, y: 220, width: 100, height: 30 }, {}, { id: 'flowClippedBtn' });

  // 8. Row 1449: will-change token boundaries & contain + :fullscreen top-layer escape
  const originWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden', willChange: 'transform-origin' });
  const originFixedBtn = makeNode('button', originWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'fixed' }, { id: 'originFixedBtn' });

  const perspWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden', willChange: 'perspective-origin' });
  const perspAbsBtn = makeNode('button', perspWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'absolute' }, { id: 'perspAbsBtn' });

  const cisWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden', willChange: 'contain-intrinsic-size' });
  const cisFixedBtn = makeNode('button', cisWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'fixed' }, { id: 'cisFixedBtn' });

  const wcContainWrap = makeNode('div', body, { x: 20, y: 20, width: 200, height: 60 }, { overflowX: 'hidden', overflowY: 'hidden', willChange: 'opacity, contain' });
  const wcContainFixedBtn = makeNode('button', wcContainWrap, { x: 320, y: 40, width: 100, height: 30 }, { position: 'fixed' }, { id: 'wcContainFixedBtn' });

  const fsWrap = makeNode('div', body, { x: 20, y: 180, width: 100, height: 60 }, { position: 'relative', overflowX: 'hidden', overflowY: 'hidden', transform: 'matrix(1, 0, 0, 1, 0, 0)' });
  const fsBox = makeNode('div', fsWrap, { x: 0, y: 0, width: 1280, height: 800 }, {}, { matches: (sel) => sel.includes(':fullscreen') });
  const fsChildBtn = makeNode('button', fsBox, { x: 500, y: 300, width: 100, height: 40 }, { position: 'absolute' }, { id: 'fsChildBtn' });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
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

  const ptFixed = obs.point({ node_id: idByAttr('fixedBtn'), x: 50, y: 15 });
  assert.deepEqual([ptFixed.x, ptFixed.y], [370, 55], 'position:fixed button escapes static overflow:hidden wrapper');

  assert.throws(() => obs.point({ node_id: idByAttr('trappedFixedBtn'), x: 50, y: 15 }), /mirror2 offscreen node/, 'position:fixed inside transformed overflow:hidden stays clipped');

  const ptAbs = obs.point({ node_id: idByAttr('escapedAbsBtn'), x: 50, y: 15 });
  assert.deepEqual([ptAbs.x, ptAbs.y], [370, 135], 'position:absolute escapes non-positioned overflow:hidden wrapper');

  assert.throws(() => obs.point({ node_id: idByAttr('clippedAbsBtn'), x: 50, y: 15 }), /mirror2 offscreen node/, 'position:absolute inside positioned overflow:hidden stays clipped');

  const ptPop = obs.point({ node_id: idByAttr('popBtn'), x: 50, y: 15 });
  assert.deepEqual([ptPop.x, ptPop.y], [370, 215], 'top-layer popover child escapes positioned overflow:hidden wrapper');

  const ptTransPopFixed = obs.point({ node_id: idByAttr('transPopFixedBtn'), x: 50, y: 15 });
  assert.deepEqual([ptTransPopFixed.x, ptTransPopFixed.y], [350, 215], 'fixed descendant inside open popover escapes transformed overflow:hidden wrapper');

  const ptY = obs.point({ node_id: idByAttr('overflowYBtn'), x: 50, y: 15 });
  assert.deepEqual([ptY.x, ptY.y], [90, 375], 'vertical overflow escapes overflow-x:clip; overflow-y:visible');

  assert.throws(() => obs.point({ node_id: idByAttr('overflowXBtn'), x: 50, y: 15 }), /mirror2 offscreen node/, 'horizontal overflow still clips under overflow-x:clip');
  assert.throws(() => obs.point({ node_id: idByAttr('flowClippedBtn'), x: 50, y: 15 }), /mirror2 offscreen node/, 'in-flow overflow inside overflow:hidden stays clipped');

  // Row 1449: hyphenated will-change tokens do not create containing blocks; will-change:contain does; :fullscreen escapes ancestor clip.
  const ptOrigin = obs.point({ node_id: idByAttr('originFixedBtn'), x: 50, y: 15 });
  assert.deepEqual([ptOrigin.x, ptOrigin.y], [370, 55], 'position:fixed escapes overflow:hidden with will-change:transform-origin');

  const ptPersp = obs.point({ node_id: idByAttr('perspAbsBtn'), x: 50, y: 15 });
  assert.deepEqual([ptPersp.x, ptPersp.y], [370, 55], 'position:absolute escapes overflow:hidden with will-change:perspective-origin');

  const ptCis = obs.point({ node_id: idByAttr('cisFixedBtn'), x: 50, y: 15 });
  assert.deepEqual([ptCis.x, ptCis.y], [370, 55], 'position:fixed escapes overflow:hidden with will-change:contain-intrinsic-size');

  assert.throws(() => obs.point({ node_id: idByAttr('wcContainFixedBtn'), x: 50, y: 15 }), /mirror2 offscreen node/, 'position:fixed inside will-change:contain overflow:hidden stays clipped');

  const ptFs = obs.point({ node_id: idByAttr('fsChildBtn'), x: 50, y: 20 });
  assert.deepEqual([ptFs.x, ptFs.y], [550, 320], 'descendant inside :fullscreen top-layer element escapes transformed overflow:hidden ancestor');

  // Keep references used
  assert.ok(fixedBtn && trappedFixedBtn && escapedAbsBtn && clippedAbsBtn && popBtn && transPopFixedBtn && overflowYBtn && overflowXBtn && flowClippedBtn && originFixedBtn && perspAbsBtn && cisFixedBtn && wcContainFixedBtn && fsChildBtn);
  obs.dispose();
});
