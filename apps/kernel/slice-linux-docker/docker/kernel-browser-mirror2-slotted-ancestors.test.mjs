import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

test('observer walks assignedSlot across Shadow DOM wrappers in invisible(), distorted(), moved(), and clip()', () => {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly {
    constructor(value) {
      const m = /^matrix\(([^)]*)\)$/.exec(String(value));
      this.is2D = true;
      if (m) {
        const [a, b, c, d] = m[1].split(',').map(Number);
        this.a = a; this.b = b; this.c = c; this.d = d;
      } else {
        this.a = 1; this.b = 0; this.c = 0; this.d = 1;
      }
    }
  }

  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };

  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'slotted-ancestors-lab',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible',
  };

  const allNodes = [];
  const makeNode = (tag, parent, rect, style = {}, extra = {}) => {
    const root = extra.root ?? (parent?.nodeType === 11 ? parent : parent?.getRootNode?.() ?? doc);
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: extra.assignedSlot ?? null,
      shadowRoot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: (name) => name === 'id' && Boolean(extra.id),
      getRootNode: () => root,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      matches: extra.matches ?? (() => false),
      querySelectorAll: () => [],
      _style: { ...defaultStyle, ...style },
    };
    if (parent) { parent.childNodes.push(node); parent.children?.push(node); }
    if (root === doc) allNodes.push(node);
    return node;
  };
  const makeShadow = (host) => {
    const sr = {
      nodeType: 11, mode: 'open', host, ownerDocument: doc, childNodes: [], children: [],
      adoptedStyleSheets: [], styleSheets: [],
      addEventListener() {}, removeEventListener() {},
      getRootNode: () => sr,
      querySelectorAll: () => [],
    };
    host.shadowRoot = sr;
    return sr;
  };

  const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
  const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  // 1. Slotted button clipped below an overflow:auto Shadow DOM wrapper.
  const scrollHost = makeNode('div', body, { x: 20, y: 20, width: 260, height: 140 }, {}, { id: 'scrollHost' });
  const scrollSr = makeShadow(scrollHost);
  const shadowPane = makeNode('div', scrollSr, { x: 20, y: 20, width: 260, height: 140 }, { overflowX: 'auto', overflowY: 'auto' }, { id: 'shadowPane', root: scrollSr });
  const scrollSlot = makeNode('slot', shadowPane, { x: 0, y: 0, width: 0, height: 0 }, { display: 'contents', overflowX: 'hidden', overflowY: 'hidden' }, { root: scrollSr });
  const slottedBtn = makeNode('button', scrollHost, { x: 40, y: 360, width: 140, height: 32 }, {}, { id: 'slottedBtn', assignedSlot: scrollSlot });

  // 2. Slotted <video> under a Shadow DOM wrapper with opacity: 0 -> invisible (omitted from snapshot.regions).
  const hiddenHost = makeNode('div', body, { x: 320, y: 20, width: 200, height: 120 }, {}, { id: 'hiddenHost' });
  const hiddenSr = makeShadow(hiddenHost);
  const hiddenWrap = makeNode('div', hiddenSr, { x: 320, y: 20, width: 200, height: 120 }, { opacity: '0' }, { root: hiddenSr });
  const hiddenSlot = makeNode('slot', hiddenWrap, { x: 320, y: 20, width: 200, height: 120 }, {}, { root: hiddenSr });
  const hiddenVideo = makeNode('video', hiddenHost, { x: 320, y: 20, width: 200, height: 120 }, {}, { id: 'hiddenVideo', assignedSlot: hiddenSlot });

  // 3. Slotted <video> and cross-origin <iframe> under a Shadow DOM wrapper with filter: hue-rotate(180deg) and scale: 1.1 -> distorted & moved.
  const fxHost = makeNode('div', body, { x: 560, y: 20, width: 200, height: 120 }, {}, { id: 'fxHost' });
  const fxSr = makeShadow(fxHost);
  const fxWrap = makeNode('div', fxSr, { x: 560, y: 20, width: 200, height: 120 }, { filter: 'hue-rotate(180deg)', scale: '1.1' }, { root: fxSr });
  const fxSlot = makeNode('slot', fxWrap, { x: 560, y: 20, width: 200, height: 120 }, {}, { root: fxSr });
  const fxVideo = makeNode('video', fxHost, { x: 560, y: 20, width: 200, height: 120 }, {}, { id: 'fxVideo', assignedSlot: fxSlot });
  const fxFrame = makeNode('iframe', fxHost, { x: 560, y: 150, width: 200, height: 120 }, {}, { id: 'fxFrame', assignedSlot: fxSlot, contentDocument: null });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {},
    setTimeout, clearTimeout, requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
    performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win;
  doc.defaultView = win;

  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-slotted');
  try {
  const snap = obs.snapshot([]);
  const idOf = (domId) => snap.nodes.find(n => n.attrs?.id === domId)?.id;

  const btnId = idOf('slottedBtn');
  const hiddenVidId = idOf('hiddenVideo');
  const fxVidId = idOf('fxVideo');
  const fxFrameId = idOf('fxFrame');
  assert.ok(btnId && hiddenVidId && fxVidId && fxFrameId, 'all slotted targets must be present in snapshot');

  // 1. Slotted button below shadowPane's 140px clip box must be detected as offscreen_node!
  assert.throws(
    () => obs.point({ node_id: btnId, x: 10, y: 10 }),
    /mirror2 offscreen node/,
    'slotted button scrolled below Shadow DOM overflow:auto wrapper must throw mirror2 offscreen node',
  );
  // Wheel mode clamps to the bottom edge of shadowPane (20 + 140 - 1 = 159), never outside shadowPane!
  const wheelPt = obs.point({ node_id: btnId, x: 10, y: 10, wheel: true });
  assert.ok(wheelPt.y >= 20 && wheelPt.y < 160, `wheel over clipped slotted button must clamp inside shadowPane [20, 160), got y=${wheelPt.y}`);

  // Once scrolled into shadowPane's visible rect, point() succeeds!
  slottedBtn.getBoundingClientRect = () => ({ x: 40, y: 80, left: 40, top: 80, width: 140, height: 32, right: 180, bottom: 112 });
  const visiblePt = obs.point({ node_id: btnId, x: 10, y: 10 });
  assert.deepEqual([visiblePt.x, visiblePt.y], [50, 90]);

  // 2. opacity: 0 shadow wrapper makes slotted <video> invisible (omitted from opaqueBoxes).
  const boxes = obs.opaqueBoxes();
  assert.equal(
    boxes.some(r => r.id === hiddenVidId),
    false,
    'slotted video under opacity:0 shadow wrapper must be omitted from opaqueBoxes',
  );

  // 3. filter + scale shadow wrapper flags slotted <video> as distorted & moved in opaqueBoxes and regionShape.
  const fxRegion = boxes.find(r => r.id === fxVidId);
  assert.ok(fxRegion, 'visible slotted video under filtered/scaled shadow wrapper appears in opaqueBoxes');
  assert.equal(fxRegion.distorted, 'filter_ancestor', `expected opaqueBoxes distorted=filter_ancestor, got ${fxRegion.distorted}`);
  const fxShape = obs.regionShape(fxVidId);
  assert.ok(fxShape, 'visible slotted video under filtered/scaled shadow wrapper has a regionShape');
  assert.equal(fxShape.distorted, 'filter_ancestor', `expected regionShape distorted=filter_ancestor, got ${fxShape.distorted}`);
  const fxFrameShape = obs.regionShape(fxFrameId);
  assert.ok(fxFrameShape, 'slotted foreign iframe under scaled shadow wrapper has a regionShape');
  assert.equal(fxFrameShape.moved, true, 'expected moved=true for scale on shadow wrapper around slotted foreign iframe');
  } finally {
    obs.dispose();
  }
});
