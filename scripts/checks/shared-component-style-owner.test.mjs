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
