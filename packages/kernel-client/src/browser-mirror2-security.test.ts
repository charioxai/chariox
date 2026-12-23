import assert from 'node:assert/strict'
import test from 'node:test'
import { validateMirror2Css } from './browser-mirror2-security.js'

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
