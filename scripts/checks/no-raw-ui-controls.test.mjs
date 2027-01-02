// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-raw-ui-controls.mjs'

const LIST = 'scripts/checks/no-raw-ui-controls.allow.json'
const listJson = entries => `${JSON.stringify(entries)}\n`

test('raw controls inside packages/ui-shell/src/design-system/ pass and comments containing <input> are ignored by the TS AST', () => {
  const r = makeRepo({
    'packages/ui-shell/src/design-system/Button.tsx': 'export const Button = () => <button type="button">OK</button>\n',
    'packages/ui-shell/src/terminal-os/clean.tsx': [
      '// Security note: never read uncontrolled <input> or <button> in comments',
      'export const Clean = () => <div>{"<select><textarea></textarea></select>"}</div>',
    ].join('\n'),
    [LIST]: '[]\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0)
  } finally {
    r.dispose()
  }
})

test('folder cap holds one total per folder (no file list): adding a raw control fails, raising fails, dropping to 0 shrinks and deletes entry', () => {
  const folder = 'packages/ui-shell/src/terminal-os/workflows'
  const r = makeRepo({
    [`${folder}/a.tsx`]: 'export const A = () => <button type="button">Save</button>\n',
    [LIST]: listJson([{ path: folder, count: 1, why: 'before rule' }]),
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'matching folder cap passes')

    // Adding a second raw control in a DIFFERENT file in the same folder exceeds the folder total
    r.write(`${folder}/b.tsx`, 'export const B = () => <input type="text" />\n')
    const added = r.run(check.name)
    assert.equal(added.status, 1)
    assert.match(added.text, /b\.tsx:1: raw <input> outside packages\/ui-shell\/src\/design-system\//)

    // Raising the folder cap in the allowlist is rejected against merge base
    r.write(LIST, listJson([{ path: folder, count: 2, why: 'before rule' }]))
    const raised = r.run(check.name)
    assert.equal(raised.status, 1)
    assert.match(raised.text, /allows 2 but the merge base allows 1/)

    // Removing all raw controls in the folder makes the cap stale and --shrink deletes it
    r.write(LIST, listJson([{ path: folder, count: 1, why: 'before rule' }]))
    r.write(`${folder}/a.tsx`, 'export const A = () => <div>Shared</div>\n')
    r.write(`${folder}/b.tsx`, 'export const B = () => <div>Shared</div>\n')
    const stale = r.run(check.name)
    assert.equal(stale.status, 1)
    assert.match(stale.text, /stale entry/)
    assert.equal(r.run(check.name, { args: ['--shrink'] }).status, 0)
    assert.equal(r.run(check.name).status, 0)
  } finally {
    r.dispose()
  }
})

test('works in Cloud mode on apps/web/src/ while ignoring tests and tsconfig excludes', () => {
  const folder = 'apps/web/src/terminal-os/machines'
  const r = makeRepo({
    'oss-ui/packages/ui-shell/package.json': '{"name":"@chariox/ui-shell"}\n',
    'apps/web/tsconfig.json': '{"exclude":["src/terminal-os/machines/excluded.tsx"]}\n',
    [`${folder}/excluded.tsx`]: 'export const Ignored = () => <button>Ignored</button>\n',
    [`${folder}/view.test.tsx`]: 'export const TestBtn = () => <button>Test</button>\n',
    [`${folder}/view.tsx`]: 'export const View = () => <select><option>a</option></select>\n',
    [LIST]: '[]\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /view\.tsx:1: raw <select> outside packages\/ui-shell\/src\/design-system\//)
    assert.ok(!res.text.includes('excluded.tsx'))
    assert.ok(!res.text.includes('view.test.tsx'))
  } finally {
    r.dispose()
  }
})

test('fails loudly when 0 JSX/TSX files are scanned', () => {
  const r = makeRepo({
    'README.md': 'empty\n',
    [LIST]: '[]\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /scanned 0 UI JSX\/TSX files/)
  } finally {
    r.dispose()
  }
})
