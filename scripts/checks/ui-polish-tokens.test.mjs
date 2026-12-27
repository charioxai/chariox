// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import { contrastRatio } from './ui-polish-tokens.mjs'

const cleanFiles = {
  'scripts/checks/ui-polish-tokens.allow.json': '[]\n',
  'packages/terminal-os-model/src/tokens/registry.ts': 'global("ui-text", "length", "14px")\nglobal("ui-text-small", "length", "12px")\n',
  'packages/terminal-os-model/src/themes/built-in.ts': 'const t = { id: "good", global: { "ink": "#111111", "paper": "#ffffff", "panel": "#f8f8f8", "line": "#b0b0b0" } }\n',
  'packages/ui-shell/src/terminal-os/sample-styles.ts': 'export const css = `.sample { font-size: var(--ui-text); }`\n',
}

test('ui-polish-tokens passes when tokens, theme contrast, and shell styles meet floors', () => {
  const r = makeRepo(cleanFiles)
  try {
    assert.equal(r.run('ui-polish-tokens').status, 0)
    assert.ok(contrastRatio('#111111', '#ffffff') > 18)
  } finally { r.dispose() }
})

test('ui-polish-tokens flags sub-floor font token, low contrast theme pair, and global font-weight flattening', () => {
  const r = makeRepo(cleanFiles)
  try {
    r.write('packages/terminal-os-model/src/tokens/registry.ts', 'global("ui-text", "length", "11px")\n')
    const badToken = r.run('ui-polish-tokens')
    assert.equal(badToken.status, 1)
    assert.match(badToken.text, /--ui-text default 11px is below 14px minimum/)

    r.write('packages/terminal-os-model/src/tokens/registry.ts', cleanFiles['packages/terminal-os-model/src/tokens/registry.ts'])
    r.write('packages/terminal-os-model/src/themes/built-in.ts', 'const t = { id: "low", global: { "ink": "#999999", "paper": "#ffffff" } }\n')
    const badContrast = r.run('ui-polish-tokens')
    assert.equal(badContrast.status, 1)
    assert.match(badContrast.text, /contrast .* < 4\.5:1/)

    r.write('packages/terminal-os-model/src/themes/built-in.ts', cleanFiles['packages/terminal-os-model/src/themes/built-in.ts'])
    r.write('packages/ui-shell/src/terminal-os/sample-styles.ts', 'export const css = `.x { font-weight: 400 !important; }`\n')
    const flatWeight = r.run('ui-polish-tokens')
    assert.equal(flatWeight.status, 1)
    assert.match(flatWeight.text, /font-weight: 400 !important/)
  } finally { r.dispose() }
})
