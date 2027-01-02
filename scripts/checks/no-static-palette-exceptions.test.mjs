// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-static-palette-exceptions.mjs'

const LIST = 'scripts/checks/no-static-palette-exceptions.allow.json'

test('allows categorical diagram slices and polarity-aware base token sheets, rejects theme-bypass hexes and static greys', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/themes/diagram-palette.ts': [
      'const light = { slices: ["#4372ca", "#a3660c"] }',
      'const dark = { slices: ["#7aa2f7", "#e0af68"] }',
      'export const diagramTheme = (d: boolean) => (d ? dark : light)',
    ].join('\n'),
    'packages/ui-shell/src/styles/tokens/part-001.ts': 'export const s = `--page: ${neutralPagePalette.dark.page};`\n',
    'packages/ui-shell/src/screenshot/dom-raster.ts': 'export const s = "var(--text)"\n',
    [LIST]: '[]\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'clean tree passes')

    // Plant one breach of each kind
    r.write('packages/terminal-os-model/src/themes/diagram-palette.ts', 'const light = { slices: ["#4372ca"], ink: "#2b2a27" }\nconst dark = { slices: ["#7aa2f7"] }\n')
    r.write('packages/ui-shell/src/styles/tokens/part-001.ts', 'export const s = `--send-bg: ${neutralPagePalette.sendBg};`\n')
    r.write('packages/ui-shell/src/screenshot/dom-raster.ts', 'export const s = `${neutralPagePalette.dark.text}`\n')
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /diagram-palette\.ts:1: hardcoded theme-bypass diagram colour light\.ink/)
    assert.match(res.text, /part-001\.ts:1: non-theme-following static grey neutralPagePalette\.sendBg/)
    assert.match(res.text, /dom-raster\.ts:1: polarity-locked colour neutralPagePalette\.dark\.text/)
  } finally {
    r.dispose()
  }
})

test('fails loudly when 0 UI/palette files are scanned', () => {
  const r = makeRepo({
    'README.md': 'empty\n',
    [LIST]: '[]\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /scanned 0 UI\/palette files/)
  } finally {
    r.dispose()
  }
})
