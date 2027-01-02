import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';

function makeObserverFixture(viewport = { width: 1058, height: 514 }) {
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
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'wheel-point',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible',
  };
  const state = { scrollX: 0, scrollY: 7500 };
  const allNodes = [];
  const makeNode = (tag, parent, docRect, style = {}, extra = {}) => {
    const fixedToViewport = extra.viewportFixed === true;
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: docRect.width, scrollHeight: docRect.height,
      clientLeft: 0, clientTop: 0, clientWidth: docRect.width, clientHeight: docRect.height,
      offsetWidth: docRect.width, offsetHeight: docRect.height,
      getAttribute: name => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: name => name === 'id' && Boolean(extra.id),
      getRootNode: () => doc,
      getBoundingClientRect: () => {
        const x = fixedToViewport ? docRect.x : docRect.x - state.scrollX;
        const y = fixedToViewport ? docRect.y : docRect.y - state.scrollY;
        return { x, y, left: x, top: y, width: docRect.width, height: docRect.height, right: x + docRect.width, bottom: y + docRect.height };
      },
      matches: extra.matches ?? (() => false),
      querySelectorAll: () => [],
      _style: { ...defaultStyle, ...style },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, { x: 0, y: 0, width: viewport.width, height: 10000 }, {}, { id: 'rootHtml' });
  const body = makeNode('body', html, { x: 0, y: 0, width: viewport.width, height: 10000 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  const section = makeNode('section', body, { x: 0, y: 7600, width: 1058, height: 400 }, { overflowX: 'hidden', overflowY: 'hidden' }, { id: 'clippedSection' });
  const card = makeNode('div', section, { x: 100, y: 7650, width: 858, height: 220 }, {}, { id: 'flowCard' });
  const fixedBanner = makeNode('div', body, { x: 24, y: 290, width: 600, height: 200 }, { position: 'fixed' }, { id: 'fixedBanner', viewportFixed: true });
  const fixedChild = makeNode('button', fixedBanner, { x: 40, y: 310, width: 200, height: 60 }, {}, { id: 'fixedChild', viewportFixed: true });
  const transWrap = makeNode('div', body, { x: 0, y: 7600, width: 1058, height: 300 }, { transform: 'matrix(1, 0, 0, 1, 0, 0)' }, { id: 'transWrap' });
  const trappedFixed = makeNode('div', transWrap, { x: 100, y: 7650, width: 858, height: 200 }, { position: 'fixed' }, { id: 'trappedFixed' });
  const innerPane = makeNode('div', body, { x: 640, y: 7540, width: 360, height: 260 }, { overflowY: 'auto' }, { id: 'innerPane' });
  const innerItem = makeNode('div', innerPane, { x: 650, y: 7620, width: 320, height: 60 }, {}, { id: 'innerItem' });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: viewport.width, innerHeight: viewport.height,
    get scrollX() { return state.scrollX; },
    get scrollY() { return state.scrollY; },
    performance: { now: () => 1000 },
    getComputedStyle: el => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const idByAttr = id => snap.nodes.find(n => n.attrs?.id === id)?.id;
  return { obs, state, idByAttr };
}

test('Row 3060: pageWheel viewer_scroll keeps wheel at pointer viewport coordinate despite smooth-scroll drift, negative offset, and overflow ancestors', () => {
  const { obs, state, idByAttr } = makeObserverFixture();
  const cardId = idByAttr('flowCard');

  // Viewer saw scrollY=7500 where flowCard sat at y=150..370 and pointer was at (529, 257),
  // so viewer offset inside flowCard is (429, 107).
  // Live Chrome smooth-scrolled UP to scrollY=7300 (moving section to y=300 and card to y=350),
  // which without viewer_scroll compensation would drag the wheel to y=457 onto a bottom fixed iframe.
  state.scrollY = 7300;
  const drifted = obs.point({ node_id: cardId, x: 429, y: 107, wheel: true });
  assert.equal(drifted.y, 457, 'without viewer_scroll, element-relative wheel drifts +200px downward');

  const fixed = obs.point({ node_id: cardId, x: 429, y: 107, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: fixed.x, y: fixed.y }, { x: 529, y: 257 }, 'with viewer_scroll, wheel stays at exact viewport pointer even above overflow:hidden ancestor top=300');

  // Negative viewer offset when element already shifted below pointer in viewer frame:
  // flowCard top at scrollY=7300 is 350; viewer offset ay=-93 means pointer was at 350-93=257.
  const negOff = obs.point({ node_id: cardId, x: 429, y: -93, wheel: true, viewer_scroll: [0, 7300] });
  assert.deepEqual({ x: negOff.x, y: negOff.y }, { x: 529, y: 257 }, 'negative wheel offset is not clamped into the moved box');

  // Element scrolled completely offscreen below viewport still maps back to pointer without throwing.
  state.scrollY = 6500;
  const offscreen = obs.point({ node_id: cardId, x: 429, y: 107, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: offscreen.x, y: offscreen.y }, { x: 529, y: 257 });

  // Truly viewport-fixed elements (and their descendants) do NOT move with root scroll,
  // so wheeling intentionally over a fixed banner/sidebar stays on that element.
  const fixedChildId = idByAttr('fixedChild');
  const onFixed = obs.point({ node_id: fixedChildId, x: 60, y: 25, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: onFixed.x, y: onFixed.y }, { x: 100, y: 335 }, 'viewport-fixed descendant keeps its viewport position');

  // position:fixed trapped inside a transformed ancestor scrolls with root, so root drift IS undone.
  state.scrollY = 7350;
  const trappedId = idByAttr('trappedFixed');
  const onTrapped = obs.point({ node_id: trappedId, x: 429, y: 107, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: onTrapped.x, y: onTrapped.y }, { x: 529, y: 257 }, 'transformed fixed ancestor still compensates root scroll');

  // Ordinary inner scrolling area under the pointer keeps receiving the wheel inside its own box
  // both without viewer_scroll (ordinary page) and with viewer_scroll (pageWheel page).
  state.scrollY = 7500;
  const innerItemId = idByAttr('innerItem');
  const innerOrdinary = obs.point({ node_id: innerItemId, x: 50, y: 30, wheel: true });
  assert.deepEqual({ x: innerOrdinary.x, y: innerOrdinary.y }, { x: 700, y: 150 }, 'ordinary inner scroller keeps pointer inside pane');
  const innerPageWheel = obs.point({ node_id: innerItemId, x: 50, y: 30, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: innerPageWheel.x, y: innerPageWheel.y }, { x: 700, y: 150 }, 'pageWheel inner scroller keeps pointer inside pane');

  // Viewer-anchored root documentElement (<html>) recovers exact pointer viewport coordinates
  // regardless of live root scroll progress or inner parallax/sticky layout shifts.
  state.scrollY = 7120;
  const rootId = idByAttr('rootHtml');
  const viaRoot = obs.point({ node_id: rootId, x: 529, y: 7500 + 257, wheel: true, viewer_scroll: [0, 7500] });
  assert.deepEqual({ x: viaRoot.x, y: viaRoot.y }, { x: 529, y: 257 }, 'root documentElement + viewer_scroll recovers exact viewport coordinate');
});

test('Row 3060: Mirror2 passes viewer_scroll from scrollBySeq only for top-level pageWheel scrolls', async () => {
  const conn = { isOpen: () => true };
  const mirror = new Mirror2({
    host: {
      browser: { connection: conn, documentIdsByTarget: new Map([['t1', 'd1']]) },
      protection: 'none',
      generation: 1,
      displays: new Map(),
      pageSize: () => ({ width: 1058, height: 514 }),
    },
  });
  const world = { ref: 'M', connection: conn, frame: { loaderId: 'd1' } };
  const stream = {
    subscription_id: 'sub1',
    tab_id: 'tab1',
    document_id: 'd1',
    policy: 'none',
    fallback: false,
    issued: 81,
    resetAt: 1,
    world,
    pageWheel: true,
    scrollBySeq: new Map([[81, [0, 7500]]]),
    frames: new Map(),
    identity: new Map(),
    attrSequence: new Map(),
    ownScrolls: new Map(),
  };
  mirror.service.require = () => stream;
  const calls = [];
  mirror.evaluate = async (_w, expr) => {
    calls.push(expr);
    if (expr.includes('.point(')) return { x: 529, y: 257, visible: true };
    return true;
  };
  const tab = { tab_id: 'tab1', target_id: 't1', document_id: 'd1' };

  await mirror.resolveInput(stream, tab, {
    subscription_id: 'sub1', sequence: 81,
    action: { kind: 'scroll', node_id: 'n1', x: 429, y: 107, delta_x: 0, delta_y: -400 },
  }, 'scope');
  assert.match(calls.at(-1), /"viewer_scroll":\[0,7500\]/, 'pageWheel scroll passes viewer_scroll for input.sequence');

  calls.length = 0;
  await mirror.resolveInput(stream, tab, {
    subscription_id: 'sub1', sequence: 81,
    action: { kind: 'click', node_id: 'n1', x: 429, y: 107 },
  }, 'scope');
  assert.doesNotMatch(calls.at(-1), /viewer_scroll/, 'click never passes viewer_scroll');

  calls.length = 0;
  stream.pageWheel = false;
  await mirror.resolveInput(stream, tab, {
    subscription_id: 'sub1', sequence: 81,
    action: { kind: 'scroll', node_id: 'n1', x: 429, y: 107, delta_x: 0, delta_y: -400 },
  }, 'scope');
  assert.doesNotMatch(calls.at(-1), /viewer_scroll/, 'non-pageWheel scroll never passes viewer_scroll');
});
