// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './shared-component-style-owner.mjs'

test('refuses adding agent-row restyling blocks outside its own style files, allows owning style files and comments', () => {
  const owner = 'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-styles.ts'
  const other = 'packages/ui-shell/src/terminal-os/pane-strip-styles.ts'
  const r = makeRepo({
    [owner]: 'export const s = `.terminal-os .agents-row.room-agent-row { display: grid; }`\n',
    [other]: 'export const p = `.terminal-os .room-shell { display: grid; }`\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'clean baseline passes')

    // Editing the agent row's own style file passes
    r.write(owner, 'export const s = `.terminal-os .agents-row.room-agent-row { display: grid; gap: 4px; }`\n')
    assert.equal(r.run(check.name).status, 0, 'changes in owning style file pass')

    // Comments mentioning .room-agent-row outside owners are ignored
    r.write(other, '// Note: .room-agent-row stays in its own style file\nexport const p = `.terminal-os .room-shell { display: grid; }`\n')
    assert.equal(r.run(check.name).status, 0, 'comments are ignored')

    // Adding a restyling block for .room-agent-item / .room-agent-menu-trigger in pane-strip-styles.ts fails
    r.write(other, [
      'export const p = `',
      '.terminal-os .room-shell[data-panel-overlay] .room-panel {',
      '  & :is(.nav-row-action, .room-agent-item) { display: flex; }',
      '  & :is(.nav-row-trailing-action, .room-agent-menu-trigger) { position: static; opacity: 1; }',
      '}',
      '`',
    ].join('\n'))
    const res = r.run(check.name)
    assert.equal(res.status, 1, 'restyling agent row in pane-strip-styles.ts must fail')
    assert.match(res.text, /pane-strip-styles\.ts:3: restyles shared agent row \(\.room-agent-item\) outside its own style file/)
    assert.match(res.text, /pane-strip-styles\.ts:4: restyles shared agent row \(\.room-agent-menu-trigger\) outside its own style file/)
    assert.match(res.text, /use the shared agent row as-is or update its own style file/)

    // Removing the override block turns the check green again
    r.write(other, 'export const p = `.terminal-os .room-shell { display: grid; }`\n')
    assert.equal(r.run(check.name).status, 0)
  } finally {
    r.dispose()
  }
})

test('catches nested /styles/<subdir>/*.ts modules, ignores multi-line block comments, hyphenated non-matches, and phone style owners', () => {
  const nested = 'packages/ui-shell/src/styles/workflows/part-001.ts'
  const phoneShell = 'packages/ui-shell/src/terminal-os/phone-shell-styles.ts'
  const phoneAssistant = 'packages/ui-shell/src/terminal-os/phone-assistant-styles.ts'
  const other = 'packages/ui-shell/src/terminal-os/pane-strip-styles.ts'
  const r = makeRepo({
    [nested]: 'export const w = `.wf-box { display: block; }`\n',
    [phoneShell]: 'export const ps = ``\n',
    [phoneAssistant]: 'export const pa = ``\n',
    [other]: 'export const p = ``\n',
  })
  try {
    // Phone style owners are allowed
    r.write(phoneShell, 'export const ps = `.agents-panel[data-phone-start-panel] .room-agent-item { min-height: 44px; }`\n')
    r.write(phoneAssistant, 'export const pa = `.phone-assistant-menu .room-agent-state { font-size: var(--ui-text-small); }`\n')
    // Multi-line block comment and hyphenated non-matching class are ignored
    r.write(other, [
      '/*',
      ' * Do not restyle .room-agent-row or .agents-item here.',
      ' */',
      'export const p = `.terminal-os .agents-row-match { color: inherit; }`',
    ].join('\n'))
    assert.equal(r.run(check.name).status, 0, 'phone owners, multi-line comments, and hyphenated non-matches pass')

    // Nested /styles/<subdir>/*.ts restyling agent row must fail
    r.write(nested, 'export const w = `.wf-box .room-agent-row { display: flex; }`\n')
    const res = r.run(check.name)
    assert.equal(res.status, 1, 'nested /styles/<subdir>/*.ts must be checked')
    assert.match(res.text, /styles\/workflows\/part-001\.ts:1: restyles shared agent row \(\.room-agent-row\) outside its own style file/)
  } finally {
    r.dispose()
  }
})
