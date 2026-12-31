// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { decodeMirror2Packet, resolveMirror2Sheets, validMirror2Sprite, validateMirror2Css, validateMirror2Packet, validateMirror2Record } from './browser-mirror2-security.js'
import type { Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'

test('Row 1449: validateMirror2Css rejects every forbidden CSS construct and CSS-escaped call while allowing safe mirror resources and Tailwind escapes', () => {
  const allowed = [
    '',
    'color: red; transform: translate3d(0px, 120px, 0px); opacity: 0.95',
    '.hero { background-image: url("mr:r1"); mask-image: url("#clip-1"); }',
    '.md\\:w-\\[100px\\] { width: calc(100% - var(--gap)); background: rgb(0, 0, 0); }',
    '.group\\/panel { color: inherit; }',
    'a { content: "x\\ny"; }',
    '.a\\:b { background-image: url("mr:r42"); }',
  ]
  for (const css of allowed) {
    assert.doesNotThrow(() => validateMirror2Css(css), `expected safe CSS to pass: ${css}`)
  }

  const forbidden = [
    '@import url("mr:r1");',
    '@IMPORT "foo.css";',
    'background: url(https://evil.example/a.png);',
    'background: url("https://evil.example/a.png");',
    'background: URL("mr:r1");',
    'background: url("mr:r1") url(data:image/png;base64,AA==);',
    'width: expression(alert(1));',
    'background: javascript:alert(1);',
    '-moz-binding: none;',
    'behavior: url("mr:r1");',
    'a { behavior : none; }',
    'background: u\\72l("https://evil.example/a.png");',
    'background: \\75rl("https://evil.example/a.png");',
    'background: u\\72 l("https://evil.example/a.png");',
    'background: \\u\\r\\l("https://evil.example/a.png");',
    'width: \\65 xpression(1);',
    'background: a\\-b(1);',
    'background: a\\\\(1);',
    'background: \\\\1(1);',
    'background: \\\\a\\\\1(1);',
    'background: \\\\\\(f\\\\;',
  ]
  for (const css of forbidden) {
    assert.throws(() => validateMirror2Css(css), /unsafe mirror CSS/, `expected forbidden CSS to throw: ${css}`)
  }
})

test('Row 1449: validateMirror2Css stays linear (no quadratic backtracking) on long identifier runs and consecutive escapes', () => {
  const cases = [
    `${'a'.repeat(40000)}\\:x { color: red; }`,
    `${'a'.repeat(40000)}\\:x { width: calc(10px); }`,
    `${'\\'.repeat(40000)}x { width: calc(10px); }`,
    `${'\\g'.repeat(20000)} { width: calc(10px); }`,
  ]
  // The fastest of five rounds counts for all five: a busy machine slows single rounds, quadratic work slows every one.
  let elapsedMs = 0
  for (const css of cases) {
    let fastest = Infinity
    for (let i = 0; i < 5; i++) {
      const t0 = performance.now()
      validateMirror2Css(css)
      fastest = Math.min(fastest, performance.now() - t0)
    }
    elapsedMs += fastest * 5
  }
  assert.ok(elapsedMs < 250, `expected linear validation without quadratic backtracking, took ${elapsedMs.toFixed(1)}ms`)
})

// The page view gives up at once on a packet it names unsafe; any other error is asked for again until its time runs out.
test('a malformed packet is refused by name, never with a program error', () => {
  const root = { id: 'n1', parent: null, kind: 'document' }
  const packet = (change: Record<string, unknown> = {}) => ({
    wire: 2, sequence: 1, base_sequence: 0, document_id: 'd', reset: true, root: 'n1', nodes: [root], ops: [], resources: [], tiles: [],
    css_width: 1280, css_height: 800, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, ...change,
  }) as unknown as Mirror2Packet
  const receive = (value: Mirror2Packet) => validateMirror2Packet(resolveMirror2Sheets(value, new Map()), new Map())
  assert.doesNotThrow(() => receive(packet()))
  assert.doesNotThrow(() => receive(packet({ ops: undefined, selection: undefined })))

  const refused: Array<[string, Record<string, unknown>]> = [
    ['nodes', { nodes: 'bad' }], ['nodes', { nodes: null }], ['node', { nodes: [null] }],
    ['adopted sheets of a node', { nodes: [{ ...root, adopted: 'bad' }] }],
    ['ops', { ops: 'bad' }], ['ops', { ops: null }], ['op', { ops: [null] }],
    ['children of an op', { ops: [{ op: 'children', id: 'n1', children: [], nodes: 'bad' }] }],
    ['sheets of an op', { ops: [{ op: 'adopted', id: 'n1', sheets: 'bad' }] }],
    ['resource', { resources: [null] }], ['tile', { tiles: [null] }],
    ['selection', { selection: 'bad' }], ['selection', { selection: [] }], ['selection', { selection: false }],
  ]
  const clear = /^(unsafe mirror |mirror packet bounds$|executable\/oversized mirror resource$|invalid mirror tile$)/
  for (const [part, change] of refused) assert.throws(() => receive(packet(change)), { message: clear }, `${part}: ${JSON.stringify(change)}`)
  for (const value of [null, undefined, 'bad', []]) {
    const wire = value as unknown as Mirror2Packet
    assert.throws(() => decodeMirror2Packet(wire), { message: clear })
    assert.throws(() => resolveMirror2Sheets(wire, new Map()), { message: clear })
    assert.throws(() => validateMirror2Packet(wire, new Map()), { message: clear })
  }
  const element = { id: 'n3', parent: 'n1', kind: 'element', tag: 'input' }
  assert.doesNotThrow(() => validateMirror2Record(element as Mirror2Record))
  for (const change of [{ attrs: null }, { attrs: 3 }, { attrs: [] }, { form: null }, { form: 'bad' }]) {
    assert.throws(() => validateMirror2Record({ ...element, ...change } as unknown as Mirror2Record), { message: clear }, JSON.stringify(change))
  }
})

test('SVG fragment validator allows colon/dot/Unicode same-document IDs and refuses external, quoted, bracketed, and encoded forms', () => {
  const allowedIds = ['#ai:x', '#ai:ph:caret-down', '#:r0:', '#:R19uludf6d6:-0', '#clip0_1:2', '#icon.arrow', '#ícono:1']
  for (const frag of allowedIds) {
    assert.doesNotThrow(() => validateMirror2Record({ id: 'n3', parent: 'n2', kind: 'element', tag: 'use', ns: 'svg', attrs: { href: frag } }), `use href ${frag}`)
    for (const attr of ['clip-path', 'mask', 'filter', 'fill']) {
      assert.doesNotThrow(() => validateMirror2Record({ id: 'n4', parent: 'n2', kind: 'element', tag: 'rect', ns: 'svg', attrs: { [attr]: `url(${frag})` } }), `${attr}=url(${frag})`)
      assert.doesNotThrow(() => validateMirror2Record({ id: 'n4', parent: 'n2', kind: 'element', tag: 'rect', ns: 'svg', attrs: { [attr]: `url("${frag}")` } }), `${attr}=url("${frag}")`)
    }
    assert.doesNotThrow(() => validateMirror2Css(`.x { clip-path: url("${frag}"); mask-image: url("${frag}"); }`), `CSS url("${frag}")`)
  }

  const refusedHrefs = [
    'javascript:alert(1)',
    '#javascript:alert(1)',
    'data:image/svg+xml,<svg/>#x',
    'http://evil.test/#x',
    'https://evil.test/s.svg#x',
    '//host#x',
    '#a"b',
    "#a'b",
    '#a)b',
    '#a(b',
    '#a[b]',
    '#a<b',
    '#a\\b',
    '#a b',
    '#a\nb',
    '#a\x00b',
    '#a%22b',
    '#a%29b',
    '#a%3ab',
    '%23ai:x',
  ]
  for (const bad of refusedHrefs) {
    assert.throws(
      () => validateMirror2Record({ id: 'n3', parent: 'n2', kind: 'element', tag: 'use', ns: 'svg', attrs: { href: bad } }),
      /unsafe mirror /,
      `must refuse SVG href: ${JSON.stringify(bad)}`,
    )
    assert.throws(
      () => validateMirror2Record({ id: 'n4', parent: 'n2', kind: 'element', tag: 'rect', ns: 'svg', attrs: { fill: `url(${bad})` } }),
      /unsafe mirror /,
      `must refuse SVG fill url(): ${JSON.stringify(bad)}`,
    )
    assert.throws(
      () => validateMirror2Css(`.x { mask-image: url("${bad}"); }`),
      /unsafe mirror CSS/,
      `must refuse CSS url(): ${JSON.stringify(bad)}`,
    )
  }
  assert.throws(
    () => validateMirror2Record({ id: 'n4', parent: 'n2', kind: 'element', tag: 'rect', ns: 'svg', attrs: { fill: 'url("#ai:x\')' } }),
    /unsafe mirror /,
    'must refuse mismatched quotes in SVG url()',
  )

  const dom = new JSDOM('<!doctype html><body></body>')
  const view = dom.window as unknown as Window & typeof globalThis
  assert.equal(
    validMirror2Sprite('<svg xmlns="http://www.w3.org/2000/svg"><symbol id="ai:x"><path fill="url(#:r0:)" d="M0 0h1"/></symbol><use href="#ai:x"/></svg>', view),
    true,
    'validMirror2Sprite allows colon IDs in href and url()',
  )
  for (const badSprite of [
    '<svg xmlns="http://www.w3.org/2000/svg"><use href="https://evil.test/#x"/></svg>',
    '<svg xmlns="http://www.w3.org/2000/svg"><use href="//host#x"/></svg>',
    '<svg xmlns="http://www.w3.org/2000/svg"><use href="#a%22b"/></svg>',
    '<svg xmlns="http://www.w3.org/2000/svg"><use href="#javascript:x"/></svg>',
    '<svg xmlns="http://www.w3.org/2000/svg"><path fill="url(#a[b])"/></svg>',
  ]) {
    assert.equal(validMirror2Sprite(badSprite, view), false, `validMirror2Sprite must refuse: ${badSprite}`)
  }
})
