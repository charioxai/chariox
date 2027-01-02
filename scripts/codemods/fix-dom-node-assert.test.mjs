// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { test } from 'node:test'
import { scanDomNodeAsserts } from '../checks/no-dom-node-assert.mjs'
import { fixDomNodeAsserts } from './fix-dom-node-assert.mjs'

test('fixDomNodeAsserts converts equal/notEqual/strictEqual/flat deepEqual, is idempotent on a 2nd run, and names unsafe deepEqual sites', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-fix-dom-assert-'))
  try {
    const file = 'packages/ui-shell/src/sample.test.tsx'
    fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true })
    fs.writeFileSync(
      path.join(dir, file),
      [
        'import assert from "node:assert/strict"',
        'export function sample(doc: Document, a: HTMLElement, b: HTMLElement, list: HTMLElement[]) {',
        '  assert.equal(doc.querySelector("button"), null, "absent")',
        '  assert.strictEqual(doc.activeElement, a)',
        '  assert.notEqual(doc.activeElement, b, "not b")',
        '  assert.notStrictEqual(a, b)',
        '  assert.deepEqual(list, [])',
        '  assert.deepEqual(list, [a, b])',
        '  assert.deepEqual({ a }, { a: b })',
        '}',
        '',
      ].join('\n'),
    )

    const first = fixDomNodeAsserts({ root: dir, files: [file] })
    assert.equal(first.converted, 6)
    assert.equal(first.filesChanged, 1)
    assert.equal(first.manual.length, 1)
    assert.equal(first.manual[0].line, 9)
    assert.match(first.manual[0].reason, /cannot be safely auto-converted/)

    const afterFirst = fs.readFileSync(path.join(dir, file), 'utf8')
    assert.match(afterFirst, /assert\.ok\(doc\.querySelector\("button"\) === null, "absent"\)/)
    assert.match(afterFirst, /assert\.ok\(doc\.activeElement === a\)/)
    assert.match(afterFirst, /assert\.ok\(doc\.activeElement !== b, "not b"\)/)
    assert.match(afterFirst, /assert\.ok\(a !== b\)/)
    assert.match(afterFirst, /assert\.equal\(list\.length, 0\)/)
    assert.match(afterFirst, /assert\.ok\(list\.length === 2 && list\[0\] === a && list\[1\] === b\)/)

    // 2nd run must be 100% idempotent (0 changes)
    const second = fixDomNodeAsserts({ root: dir, files: [file] })
    assert.equal(second.converted, 0)
    assert.equal(second.filesChanged, 0)
    assert.equal(second.manual.length, 1)
    assert.equal(fs.readFileSync(path.join(dir, file), 'utf8'), afterFirst)

    // Removing the manual deepEqual leaves zero no-dom-node-assert findings
    fs.writeFileSync(path.join(dir, file), afterFirst.replace('  assert.deepEqual({ a }, { a: b })\n', ''))
    assert.deepEqual(scanDomNodeAsserts(dir, [file]), [])
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})
