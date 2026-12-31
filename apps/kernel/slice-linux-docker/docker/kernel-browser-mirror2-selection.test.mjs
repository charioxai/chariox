// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

test('row 2925: mirror2 observer snaps element-endpoint selections across headings and pictures to enclosed mirrored text', () => {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } }

  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };

  let currentSelection = null;
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'article-lab',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [], childNodes: [], children: [],
    getElementsByTagName: () => [], querySelectorAll: () => [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {},
    getSelection: () => currentSelection,
    visibilityState: 'visible',
  };

  const makeEl = (tag, parent, attrs = {}) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      ownerDocument: doc, parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      childNodes: [], children: [], isConnected: true, assignedSlot: null, shadowRoot: null,
      attributes: Object.entries(attrs).map(([name, value]) => ({ name, value })),
      getAttribute: k => (Object.hasOwn(attrs, k) ? attrs[k] : null),
      hasAttribute: k => Object.hasOwn(attrs, k),
      getRootNode: () => doc,
      matches: () => false,
      closest: () => null,
      contains(other) { for (let c = other; c; c = c.parentNode) if (c === node) return true; return false; },
      getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 400, height: 30, right: 400, bottom: 30 }),
      getClientRects: () => [{ x: 0, y: 0, left: 0, top: 0, width: 400, height: 30, right: 400, bottom: 30 }],
      scrollLeft: 0, scrollTop: 0, scrollWidth: 400, scrollHeight: 30, clientWidth: 400, clientHeight: 30,
      offsetWidth: 400, offsetHeight: 30, clientLeft: 0, clientTop: 0,
      _style: defaultStyle,
    };
    if (parent) {
      parent.childNodes.push(node);
      if (parent.children) parent.children.push(node);
    }
    return node;
  };
  const makeText = (data, parent) => {
    const node = {
      nodeType: 3, data, textContent: data, length: data.length,
      ownerDocument: doc, parentNode: parent, parentElement: parent,
      isConnected: true, assignedSlot: null, getRootNode: () => doc,
    };
    parent.childNodes.push(node);
    return node;
  };

  const html = makeEl('html', doc);
  const head = makeEl('head', html);
  const body = makeEl('body', html);
  doc.documentElement = html;
  doc.head = head;
  doc.body = body;
  const article = makeEl('article', body);
  const h2 = makeEl('h2', article);
  const link = makeEl('a', h2, { href: '/story' });
  const h2Text = makeText('Breaking headline', link);
  const figure = makeEl('figure', article);
  makeEl('img', figure, { src: '/photo.jpg', alt: 'Photo' });
  const p = makeEl('p', article);
  const pText = makeText('First paragraph of the article.', p);

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
    devicePixelRatio: 1, innerWidth: 1440, innerHeight: 900, scrollX: 0, scrollY: 0,
    getComputedStyle: el => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {},
    setTimeout, clearTimeout, requestAnimationFrame: fn => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
    performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win;
  doc.defaultView = win;

  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-selection');
  try {
    // Case 1: Forward selection ending on <figure> (e.g. triple-click or drag from heading to picture).
    currentSelection = {
      rangeCount: 1, isCollapsed: false, direction: 'forward',
      anchorNode: h2, anchorOffset: 0,
      focusNode: figure, focusOffset: 0,
      getRangeAt: () => ({ startContainer: h2, startOffset: 0, endContainer: figure, endOffset: 0, collapsed: false }),
    };
    const snap1 = obs.snapshot([]);
    const h2TextId = snap1.nodes.find(n => n.kind === 'text' && n.text === 'Breaking headline')?.id;
    const pTextId = snap1.nodes.find(n => n.kind === 'text' && n.text === 'First paragraph of the article.')?.id;
    assert.ok(h2TextId && pTextId, 'expected text nodes in snapshot');
    assert.deepEqual({ ...snap1.selection }, {
      anchor_id: h2TextId, anchor_offset: 0,
      focus_id: h2TextId, focus_offset: h2Text.length,
    }, 'element-endpoint selection ending at <figure> must snap to enclosed heading text');

    // Case 2: Backward selection starting on <p> text and ending at <article> offset 0 (heading boundary).
    currentSelection = {
      rangeCount: 1, isCollapsed: false, direction: 'backward',
      anchorNode: pText, anchorOffset: 15,
      focusNode: article, focusOffset: 0,
      getRangeAt: () => ({ startContainer: article, startOffset: 0, endContainer: pText, endOffset: 15, collapsed: false }),
    };
    const snap2 = obs.snapshot([]);
    assert.deepEqual({ ...snap2.selection }, {
      anchor_id: pTextId, anchor_offset: 15,
      focus_id: h2TextId, focus_offset: 0,
    }, 'backward element-endpoint selection across picture and heading must snap to enclosed text');
  } finally {
    obs.dispose();
  }
});
