// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';
import { mirror2ObserverExpression, sanitizeMirrorCss } from './kernel-browser-mirror2-observer.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SECURITY_TS = path.resolve(HERE, '../../../../packages/ui-shell/src/kernel/browser-mirror2-security.ts');
const OBSERVER_MJS = path.resolve(HERE, './kernel-browser-mirror2-observer.mjs');

function createSvgObserverHarness() {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px', cssText: '',
  };
  const HTML_NS = 'http://www.w3.org/1999/xhtml';
  const SVG_NS = 'http://www.w3.org/2000/svg';
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'svg-fragments',
    baseURI: 'https://site.example/', location: { href: 'https://site.example/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible',
  };
  const allNodes = [];
  const makeNode = (tag, parent, ns = HTML_NS, attrsObj = {}) => {
    const attrMap = new Map(Object.entries(attrsObj));
    const node = {
      nodeType: 1, tagName: ns === HTML_NS ? tag.toUpperCase() : tag, localName: tag, namespaceURI: ns,
      get attributes() { return [...attrMap.entries()].map(([name, value]) => ({ name, value })); },
      childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, baseURI: doc.baseURI, isConnected: true, assignedSlot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: 20, scrollHeight: 20,
      clientLeft: 0, clientTop: 0, clientWidth: 20, clientHeight: 20, offsetWidth: 20, offsetHeight: 20,
      style: { cssText: attrsObj.style ?? '' },
      getAttribute: (name) => attrMap.has(name) ? attrMap.get(name) : null,
      hasAttribute: (name) => attrMap.has(name),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: 10, y: 10, left: 10, top: 10, width: 20, height: 20, right: 30, bottom: 30 }),
      matches: () => false, querySelectorAll: () => [],
      _style: defaultStyle,
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, HTML_NS);
  const body = makeNode('body', html, HTML_NS);
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  const svg = makeNode('svg', body, SVG_NS, { width: '16', height: '16' });
  const allowedUses = [
    ['use-ai', '#ai:x'],
    ['use-caret', '#ai:ph:caret-down'],
    ['use-react', '#:r0:'],
    ['use-clip', '#clip0_1:2'],
    ['use-dot', '#icon.arrow'],
    ['use-unicode', '#ícono:1'],
    ['use-sprite', '/icons/sprite.svg#ai:ph:caret-down'],
  ];
  for (const [id, href] of allowedUses) makeNode('use', svg, SVG_NS, { id, href });

  makeNode('rect', svg, SVG_NS, {
    id: 'paint-refs',
    fill: 'url(#:r0:)',
    'clip-path': 'url("#clip0_1:2")',
    mask: "url('#icon.arrow')",
    filter: 'url(#ai:fx:1)',
    style: 'clip-path: url(#:r0:); mask-image: url("#icon.arrow"); filter: url(\'#ai:fx:1\');',
  });

  const refusedUses = [
    ['bad-js', 'javascript:alert(1)'],
    ['bad-hash-js', '#javascript:alert(1)'],
    ['bad-data', 'data:image/svg+xml,<svg/>#x'],
    ['bad-http', 'http://evil.test/#x'],
    ['bad-https', 'https://evil.test/s.svg#x'],
    ['bad-proto-rel', '//host#x'],
    ['bad-dquote', '#a"b'],
    ['bad-squote', "#a'b"],
    ['bad-rparen', '#a)b'],
    ['bad-lparen', '#a(b'],
    ['bad-bracket', '#a[b]'],
    ['bad-lt', '#a<b'],
    ['bad-bslash', '#a\\b'],
    ['bad-space', '#a b'],
    ['bad-ctrl', '#a\nb'],
    ['bad-pct-quote', '#a%22b'],
    ['bad-pct-paren', '#a%29b'],
    ['bad-pct-colon', '#a%3ab'],
    ['bad-pct-hash', '%23ai:x'],
  ];
  for (const [id, href] of refusedUses) {
    makeNode('use', svg, SVG_NS, { id, href });
    makeNode('a', svg, SVG_NS, { id: `${id}-a`, href });
  }

  const refusedPaints = [
    ['bad-fill-js', { fill: 'url(javascript:alert(1))' }],
    ['bad-fill-hash-js', { fill: 'url(#javascript:alert(1))' }],
    ['bad-fill-data', { fill: 'url(data:image/svg+xml,#x)' }],
    ['bad-fill-https', { fill: 'url(https://evil.test/#x)' }],
    ['bad-fill-proto', { fill: 'url(//host#x)' }],
    ['bad-fill-mismatch', { fill: 'url("#ai:x\')' }],
    ['bad-fill-quote', { fill: 'url(#a"b)' }],
    ['bad-fill-bracket', { fill: 'url(#a[b])' }],
    ['bad-fill-pct', { fill: 'url(#a%22b)' }],
  ];
  for (const [id, attrs] of refusedPaints) makeNode('rect', svg, SVG_NS, { id, ...attrs });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 }, getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s-svg-frag');
  const snap = obs.snapshot([]);
  const byId = (id) => snap.nodes.find(n => n.attrs?.id === id);
  return { obs, byId, dispose: () => obs.dispose() };
}

test('SVG fragment rule stays identical between kernel observer and UI security validator', () => {
  const obsSrc = readFileSync(OBSERVER_MJS, 'utf8');
  const secSrc = readFileSync(SECURITY_TS, 'utf8');
  const obsMatch = /export const MIRROR2_FRAGMENT_BODY\s*=\s*(['"`])((?:\\.|(?!\1).)*)\1/.exec(obsSrc);
  const secMatch = /export const MIRROR2_FRAGMENT_BODY\s*=\s*(['"`])((?:\\.|(?!\1).)*)\1/.exec(secSrc);
  assert.ok(obsMatch, 'kernel-browser-mirror2-observer.mjs must export MIRROR2_FRAGMENT_BODY');
  assert.ok(secMatch, 'browser-mirror2-security.ts must export MIRROR2_FRAGMENT_BODY');
  assert.equal(obsMatch[2], secMatch[2], 'kernel and UI MIRROR2_FRAGMENT_BODY constants must match verbatim');
});

test('Observer preserves valid same-document SVG fragment IDs with colons, dots, and Unicode while refusing unsafe/encoded values', () => {
  const h = createSvgObserverHarness();
  try {
    assert.equal(h.byId('use-ai')?.attrs?.href, '#ai:x');
    assert.equal(h.byId('use-caret')?.attrs?.href, '#ai:ph:caret-down');
    assert.equal(h.byId('use-react')?.attrs?.href, '#:r0:');
    assert.equal(h.byId('use-clip')?.attrs?.href, '#clip0_1:2');
    assert.equal(h.byId('use-dot')?.attrs?.href, '#icon.arrow');
    assert.equal(h.byId('use-unicode')?.attrs?.href, '#ícono:1');
    assert.equal(h.byId('use-sprite')?.attrs?.href, '#ai:ph:caret-down');

    const paint = h.byId('paint-refs');
    assert.equal(paint?.attrs?.fill, 'url(#:r0:)');
    assert.equal(paint?.attrs?.['clip-path'], 'url("#clip0_1:2")');
    assert.equal(paint?.attrs?.mask, "url('#icon.arrow')");
    assert.equal(paint?.attrs?.filter, 'url(#ai:fx:1)');
    assert.equal(paint?.attrs?.style, 'clip-path: url("#:r0:"); mask-image: url("#icon.arrow"); filter: url("#ai:fx:1");');

    for (const id of [
      'bad-js', 'bad-hash-js', 'bad-data', 'bad-http', 'bad-https', 'bad-proto-rel',
      'bad-dquote', 'bad-squote', 'bad-rparen', 'bad-lparen', 'bad-bracket', 'bad-lt',
      'bad-bslash', 'bad-space', 'bad-ctrl', 'bad-pct-quote', 'bad-pct-paren', 'bad-pct-colon', 'bad-pct-hash',
    ]) {
      // Non-<use> SVG elements never accept non-fragment hrefs at all.
      assert.equal(h.byId(`${id}-a`)?.attrs?.href, undefined, `${id}-a must drop href`);
      const node = h.byId(id);
      assert.ok(node, `expected node ${id}`);
      if (id === 'bad-data' || id === 'bad-http' || id === 'bad-https' || id === 'bad-proto-rel') {
        // Protocol 501 external/data sprite URLs travel only as kernel-sanitized resource keys (`res`),
        // never as raw external/data hrefs on the element.
        if (node.attrs?.href !== undefined) {
          assert.equal(node.attrs.href, '#x', `${id} may only carry sanitized fragment, never raw URL`);
          assert.ok(node.res, `${id} must bind through kernel sprite resource key`);
        }
      } else {
        assert.equal(node.attrs?.href, undefined, `${id} must drop href, got ${node.attrs?.href}`);
      }
    }

    for (const id of [
      'bad-fill-js', 'bad-fill-hash-js', 'bad-fill-data', 'bad-fill-https',
      'bad-fill-proto', 'bad-fill-mismatch', 'bad-fill-quote', 'bad-fill-bracket', 'bad-fill-pct',
    ]) {
      assert.equal(h.byId(id)?.attrs?.fill, undefined, `${id} must drop unsafe fill`);
    }
  } finally {
    h.dispose();
  }
});

test('sanitizeMirrorCss re-emits valid same-document fragment url("#...") and drops invalid/encoded fragments to none', () => {
  const rewrite = css => sanitizeMirrorCss(css, 'https://site.example/', () => null);

  assert.equal(rewrite('.a { clip-path: url(#:r0:); }'), '.a { clip-path: url("#:r0:"); }');
  assert.equal(rewrite('.a { mask-image: url(\'#ai:ph:caret-down\'); }'), '.a { mask-image: url("#ai:ph:caret-down"); }');
  assert.equal(rewrite('.a { filter: url("#clip0_1:2"); }'), '.a { filter: url("#clip0_1:2"); }');
  assert.equal(rewrite('.a { fill: url(#icon.arrow); }'), '.a { fill: url("#icon.arrow"); }');
  assert.equal(rewrite('.a { fill: url(#ícono:1); }'), '.a { fill: url("#ícono:1"); }');

  const refusedExactNone = [
    '.a { mask: url("javascript:alert(1)"); }',
    '.a { mask: url("#javascript:alert(1)"); }',
    '.a { mask: url(data:image/svg+xml,#x); }',
    '.a { mask: url(https://evil.test/#x); }',
    '.a { mask: url(//host#x); }',
    '.a { mask: url("#a\\"b"); }',
    '.a { mask: url("#a)b"); }',
    '.a { mask: url("#a[b]"); }',
    '.a { mask: url("#a\\\\b"); }',
    '.a { mask: url("#a b"); }',
    '.a { mask: url("#a%22b"); }',
    '.a { mask: url("#a%29b"); }',
    '.a { mask: url("#a\\22 b"); }',
  ];
  for (const css of refusedExactNone) {
    assert.equal(rewrite(css), '.a { mask: none; }', `must drop invalid CSS fragment: ${css}`);
  }
  const unquotedJs = rewrite('.a { mask: url(javascript:alert(1)); }');
  assert.doesNotMatch(unquotedJs, /url\s*\(|javascript:/i, `must strip unquoted javascript url(): ${unquotedJs}`);
});
