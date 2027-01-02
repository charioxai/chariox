// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-raw-ui-controls-per-file.mjs'

test('blocks adding a raw control to one file even when another file in the same folder removes more', () => {
  const folder = 'packages/ui-shell/src/terminal-os'
  const r = makeRepo({
    [`${folder}/menu.tsx`]: 'export const M = () => <div><button>1</button><button>2</button><button>3</button></div>\n',
    [`${folder}/row.tsx`]: 'export const R = () => <div><button>Open</button></div>\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'clean baseline passes')

    // Remove 3 raw buttons from menu.tsx, but add 1 raw button to row.tsx (net folder total drops by 2)
    r.write(`${folder}/menu.tsx`, 'export const M = () => <div>Empty</div>\n')
    r.write(`${folder}/row.tsx`, 'export const R = () => <div><button>Open</button><button>Hide</button></div>\n')

    const res = r.run(check.name)
    assert.equal(res.status, 1, 'per-file increase must fail even when folder total shrinks')
    assert.match(res.text, /row\.tsx:1: adds raw <button> control \(2 vs 1 on base\)/)
    assert.match(res.text, /use a shared control from packages\/ui-shell\/src\/design-system\//)

    // Removing the added raw button turns the check green again
    r.write(`${folder}/row.tsx`, 'export const R = () => <div><button>Open</button></div>\n')
    assert.equal(r.run(check.name).status, 0)
  } finally {
    r.dispose()
  }
})

test('blocks a new file with a raw control outside design-system, allows design-system and test files', () => {
  const r = makeRepo({
    'packages/ui-shell/src/design-system/Button.tsx': 'export const Button = () => <button>OK</button>\n',
  })
  try {
    r.write('packages/ui-shell/src/design-system/IconBtn.tsx', 'export const IconBtn = () => <button>X</button>\n')
    r.write('packages/ui-shell/src/terminal-os/row.test.tsx', 'export const T = () => <button>Test</button>\n')
    assert.equal(r.run(check.name).status, 0)

    r.write('packages/ui-shell/src/terminal-os/new-view.tsx', 'export const V = () => <input type="text" />\n')
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /new-view\.tsx:1: adds raw <input> control \(1 vs 0 on base\)/)
  } finally {
    r.dispose()
  }
})

test('compares a renamed file against its old path at base, and still catches adding a new raw control after rename', () => {
  const oldPath = 'packages/ui-shell/src/terminal-os/old-panel.tsx'
  const newPath = 'packages/ui-shell/src/terminal-os/new-panel.tsx'
  const r = makeRepo({
    [oldPath]: 'export const Panel = () => <div><button>One</button><button>Two</button></div>\n',
  })
  try {
    r.git('mv', oldPath, newPath)
    assert.equal(r.run(check.name).status, 0, 'pure git mv rename keeps base count')

    r.write(newPath, 'export const Panel = () => <div><button>One</button><button>Two</button><button>Three</button></div>\n')
    const res = r.run(check.name)
    assert.equal(res.status, 1, 'adding a raw control after rename must still fail')
    assert.match(res.text, /new-panel\.tsx:1: adds raw <button> control \(3 vs 2 on base\)/)
  } finally {
    r.dispose()
  }
})
