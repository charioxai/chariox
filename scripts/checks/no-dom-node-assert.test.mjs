import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const LIST = 'scripts/checks/no-dom-node-assert.allow.json'
const TEST_FILE = 'apps/web/src/example.test.ts'

test('planting a failing DOM-node assert.equal fails lint with the safe-assert guidance', () => {
  const r = makeRepo({
    [TEST_FILE]: 'import assert from "node:assert/strict"\nexport function check(doc: Document) {\n  assert.ok(!doc.querySelector("button"))\n}\n',
  })
  try {
    assert.equal(r.run('no-dom-node-assert').status, 0)
    r.write(TEST_FILE, 'import assert from "node:assert/strict"\nexport function check(doc: Document) {\n  assert.equal(doc.querySelector("button"), null)\n}\n')
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    assert.match(result.text, /assert\.equal compares a DOM value/)
    assert.match(result.text, /assert\.ok\(!node\)/)
    assert.match(result.text, /text\/attribute/)
  } finally {
    r.dispose()
  }
})

test('rejects strictEqual, notEqual, deepEqual, aliased nodes, and destructured assert imports on DOM values', () => {
  const r = makeRepo({
    [TEST_FILE]: [
      'import assert, { equal, deepEqual as de } from "node:assert/strict"',
      'export function check(doc: Document, input: HTMLInputElement) {',
      '  const btn = doc.querySelector("button")',
      '  assert.strictEqual(doc.activeElement, input)',
      '  assert.notEqual(btn, input)',
      '  assert.deepEqual([...doc.querySelectorAll("button")], [])',
      '  assert.deepStrictEqual({ node: btn }, { node: null })',
      '  equal(btn, null)',
      '  de([btn], [null])',
      '}',
    ].join('\n') + '\n',
  })
  try {
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    const lines = result.text.split('\n').filter(line => line.startsWith(`${TEST_FILE}:`))
    assert.equal(lines.length, 6, result.text)
  } finally {
    r.dispose()
  }
})

test('rejects direct DOM queries, array literals, spreads, and object literals in untyped .mjs web test files', () => {
  const file = 'apps/web/scripts/example.test.mjs'
  const r = makeRepo({
    [file]: [
      'import assert from "node:assert/strict"',
      'export function check(doc) {',
      '  assert.equal(doc.querySelector("[role=alert]"), null)',
      '  assert.deepEqual([doc.querySelector("button")], [])',
      '  assert.deepEqual([...doc.querySelectorAll("button")], [])',
      '  assert.deepStrictEqual({ node: doc.querySelector("button") }, { node: null })',
      '}',
    ].join('\n') + '\n',
  })
  try {
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    const lines = result.text.split('\n').filter(line => line.startsWith(`${file}:`))
    assert.equal(lines.length, 4, result.text)
  } finally {
    r.dispose()
  }
})

test('rejects ReadonlyArray<Element> and ignores non-DOM types named Node', () => {
  const r = makeRepo({
    [TEST_FILE]: [
      'import assert from "node:assert/strict"',
      'interface Node { id: string }',
      'export function check(nodes: readonly Element[], custom: Node) {',
      '  assert.equal(custom, custom)',
      '  assert.deepEqual(nodes, [])',
      '}',
    ].join('\n') + '\n',
  })
  try {
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    const lines = result.text.split('\n').filter(line => line.startsWith(`${TEST_FILE}:`))
    assert.equal(lines.length, 1, result.text)
    assert.match(lines[0], /readonly Element\[\]/)
  } finally {
    r.dispose()
  }
})

test('allows assert.ok on DOM nodes and assert.equal / deepEqual on primitive text and attributes', () => {
  const r = makeRepo({
    [TEST_FILE]: [
      'import assert from "node:assert/strict"',
      'export function check(doc: Document, input: HTMLInputElement) {',
      '  const btn = doc.querySelector("button")',
      '  assert.ok(!btn)',
      '  assert.ok(doc.activeElement === input)',
      '  assert.equal(btn?.textContent, "Save")',
      '  assert.equal(btn?.getAttribute("aria-label"), "Save")',
      '  assert.equal(btn?.tagName, "BUTTON")',
      '  assert.deepEqual([...doc.querySelectorAll("button")].map(el => el.textContent), ["Save"])',
      '}',
    ].join('\n') + '\n',
  })
  try {
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 0, result.text)
  } finally {
    r.dispose()
  }
})

test('rejects re-introducing the retired allowlist file', () => {
  const r = makeRepo({
    [TEST_FILE]: 'import assert from "node:assert/strict"\nexport function check(doc: Document) {\n  assert.ok(!doc.querySelector("button"))\n}\n',
  })
  try {
    r.write(LIST, `[{"path":"${TEST_FILE}","count":1,"why":"legacy"}]\n`)
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    assert.match(result.text, /allowlist retired/)
  } finally {
    r.dispose()
  }
})

test('fails loudly when 0 UI test files are scanned', () => {
  const r = makeRepo({ 'README.md': 'empty\n' })
  try {
    const result = r.run('no-dom-node-assert')
    assert.equal(result.status, 1)
    assert.match(result.text, /scanned 0 UI test files/)
  } finally {
    r.dispose()
  }
})
