// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { scanStyleText } from './no-marked-left-bar.mjs'

test('no-marked-left-bar refuses retired --glass-accent-bar token and left bars on marked controls', () => {
  const glassBar = scanStyleText(
    'packages/ui-shell/src/terminal-os/material-styles.ts',
    '.terminal-os .shell :is(.nav-row.active,.window-tab.active) { background: var(--surface-selected); box-shadow: var(--glass-accent-bar) !important; }',
  )
  assert.ok(glassBar.length >= 1, 'retired --glass-accent-bar must be refused')

  const insetBar = scanStyleText(
    'packages/ui-shell/src/terminal-os/material-styles.ts',
    '.terminal-os .shell .nav-row.active { background: var(--surface-selected); box-shadow: inset 3px 0 0 var(--accent); }',
  )
  assert.equal(insetBar.length, 1, 'left inset bar on .nav-row.active must be refused')

  const mailChecked = scanStyleText(
    'apps/mail/ui/styles.css',
    '.msg-row.checked { box-shadow: inset 2px 0 0 var(--text); }',
  )
  assert.equal(mailChecked.length, 1, 'left inset bar on .msg-row.checked must be refused')

  const workChoice = scanStyleText(
    'packages/ui-shell/src/terminal-os/prototype-styles.ts',
    '.terminal-os .agent-work-item[data-work-choice="true"] { border-left: var(--line-2) solid var(--accent); }',
  )
  assert.equal(workChoice.length, 1, 'border-left bar on .agent-work-item[data-work-choice="true"] must be refused')

  const roomJump = scanStyleText(
    'packages/ui-shell/src/terminal-os/room-view-styles.ts',
    '.terminal-os .inner-panel-tabs .view-visible { border-left: calc(var(--px)*2) solid var(--accent); }',
  )
  assert.equal(roomJump.length, 1, '.inner-panel-tabs .view-visible must not use shifting border-left')
})

test('no-marked-left-bar allows shared filled background, non-shifting Room multi-open exception, blockquotes, and calendar swatches', () => {
  const clean = [
    ['packages/ui-shell/src/terminal-os/material-styles.ts', '.terminal-os .shell :is(.nav-row.active,.nav-row[data-pressed],.window-tab.active) { background: var(--surface-selected); color: var(--ink); }'],
    ['packages/ui-shell/src/terminal-os/room-view-styles.ts', '.terminal-os .inner-panel-tabs .view-visible { box-shadow: inset calc(var(--px) * 2) 0 0 var(--accent); }'],
    ['packages/ui-shell/src/terminal-os/pane-styles.ts', '.ap-md blockquote { border-left: calc(var(--px) * 3) solid var(--line); }'],
    ['apps/calendar/ui/styles.css', '.event { border-left: 3px solid var(--cal-color, var(--cal-0)); }'],
    ['apps/mail/ui/styles.css', '.msg-row.selected, .msg-row.checked { background: var(--surface-selected); }'],
  ]
  for (const [file, css] of clean) {
    assert.deepEqual(scanStyleText(file, css), [], `clean CSS in ${file} must pass`)
  }
})
