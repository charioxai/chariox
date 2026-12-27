// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const cleanFiles = {
  'scripts/checks/ui-type-scale.allow.json': '[]\n',
  'packages/ui-shell/src/terminal-os/good-styles.ts': 'export const css = `.row { font-size: var(--ui-text-small); }`\n',
}

test('ui-type-scale passes for approved scale tokens', () => {
  const r = makeRepo(cleanFiles)
  try {
    assert.equal(r.run('ui-type-scale').status, 0)
  } finally { r.dispose() }
})

test('ui-type-scale flags raw px font-size, forbidden sub-12px tokens, inline fontSize, and mid-word tile wrap', () => {
  const r = makeRepo(cleanFiles)
  try {
    r.write('packages/ui-shell/src/terminal-os/bad-styles.ts', 'export const css = `.x { font-size: 11px; }`\n')
    const rawPx = r.run('ui-type-scale')
    assert.equal(rawPx.status, 1)
    assert.match(rawPx.text, /font-size: 11px/)

    r.write('packages/ui-shell/src/terminal-os/bad-styles.ts', 'export const css = `.x { font-size: var(--ap-chrome-small); }`\n')
    const sub12 = r.run('ui-type-scale')
    assert.equal(sub12.status, 1)
    assert.match(sub12.text, /forbidden sub-12px token/)

    r.write('packages/ui-shell/src/terminal-os/bad-styles.ts', 'export const el = { style: { fontSize: 13 } }\n')
    const inline = r.run('ui-type-scale')
    assert.equal(inline.status, 1)
    assert.match(inline.text, /inline fontSize: 13/)

    r.write('packages/ui-shell/src/terminal-os/bad-styles.ts', 'export const css = `.desktop-tile-caption { overflow-wrap: break-word; }`\n')
    const wrap = r.run('ui-type-scale')
    assert.equal(wrap.status, 1)
    assert.match(wrap.text, /mid-word wrap rule on app tile label/)
  } finally { r.dispose() }
})
