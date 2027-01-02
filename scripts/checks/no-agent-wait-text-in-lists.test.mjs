// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-agent-wait-text-in-lists.mjs'

test('allows wait text in agent pane, refuses waitingForText/roomAgentWaitText/data-agent-wait/agents-wait-line outside pane', () => {
  const r = makeRepo({
    'packages/ui-shell/src/terminal-os/pane-activity.tsx':
      'export const WaitRow = () => <span>Waiting for CI build</span>\n',
    'packages/ui-shell/src/terminal-os/agent-pane.tsx':
      'export const Pane = () => <span>Waiting for your answer</span>\n',
    'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-parts.tsx':
      'export const Row = () => <div className="agents-row"><span>Lead</span></div>\n',
    'packages/ui-shell/src/terminal-os/room-agent-rows.tsx':
      'export const Rows = () => <div className="room-agent-row"><span>Worker</span></div>\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'clean tree passes')

    // Comments mentioning waitingForText or "Waiting for" are ignored
    r.write(
      'packages/ui-shell/src/terminal-os/room-agent-rows.tsx',
      '// Row 3286: never use roomAgentWaitText or "Waiting for" here\nexport const Rows = () => <div className="room-agent-row"><span>Worker</span></div>\n',
    )
    assert.equal(r.run(check.name).status, 0, 'comments are ignored')

    // Importing waitingForText / rendering agents-wait-line in agents-panel-parts.tsx fails
    r.write(
      'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-parts.tsx',
      [
        'import { waitingForText } from "@chariox/terminal-domain"',
        'export const Row = ({ on }: any) => <small className="agents-wait-line" data-agent-wait="a">{waitingForText(on, 0)}</small>',
      ].join('\n'),
    )
    const res1 = r.run(check.name)
    assert.equal(res1.status, 1, 'waitingForText in agents-panel-parts.tsx must fail')
    assert.match(res1.text, /agents-panel-parts\.tsx:1: uses waitingForText outside the agent pane/)
    assert.match(res1.text, /agents-panel-parts\.tsx:2: uses agents-wait-line outside the agent pane/)
  } finally {
    r.dispose()
  }
})

test('catches planted wait text in a brand-new file under another name and in a tooltip', () => {
  const r = makeRepo({
    'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-parts.tsx':
      'export const Row = () => <div className="agents-row"><span>Lead</span></div>\n',
  })
  try {
    // Planted 1: wait text in a brand-new file under another name importing roomAgentWaitText
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      'import { roomAgentWaitText } from "@chariox/terminal-domain"\nexport const Card = (a: any) => <div>{roomAgentWaitText(a.liveness, null, 0)}</div>\n',
    )
    const resNewImport = r.run(check.name)
    assert.equal(resNewImport.status, 1, 'new file importing roomAgentWaitText must fail')
    assert.match(resNewImport.text, /sidebar-roster-card\.tsx:1: uses roomAgentWaitText outside the agent pane/)

    // Planted 2: literal "Waiting for" in a brand-new file drawing an agent row (even without importing helpers)
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      'export const Card = () => <div className="room-agent-item"><span>Waiting for deploy</span></div>\n',
    )
    const resNewLiteral = r.run(check.name)
    assert.equal(resNewLiteral.status, 1, 'literal "Waiting for" in new agent-row file must fail')
    assert.match(resNewLiteral.text, /sidebar-roster-card\.tsx:1: renders "Waiting for" text in an agent row or list/)

    // Planted 3: wait text hidden as a tooltip on an agent row
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      'export const Card = () => <div className="agents-item" data-tooltip="Waiting for CI build"><span>Lead</span></div>\n',
    )
    const resTooltip = r.run(check.name)
    assert.equal(resTooltip.status, 1, 'tooltip with "Waiting for" on an agent row must fail')
    assert.match(resTooltip.text, /sidebar-roster-card\.tsx:1: renders "Waiting for" text in an agent row or list/)

    // Planted 4: surviving waitReasonText / waitSentence helpers and https:// URL before wait text on same line
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      'import { waitReasonText } from "@chariox/terminal-domain"\nexport const Card = (a: any) => <a href="https://example.com" data-tooltip={waitReasonText(a.on)}>Lead</a>\n',
    )
    const resSurviving = r.run(check.name)
    assert.equal(resSurviving.status, 1, 'waitReasonText after https:// URL on same line must fail')
    assert.match(resSurviving.text, /sidebar-roster-card\.tsx:1: uses waitReasonText outside the agent pane/)
    assert.match(resSurviving.text, /sidebar-roster-card\.tsx:2: uses waitReasonText outside the agent pane/)

    // Planted 5: new file using only data-agent={id} + literal "Waiting for"
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      'export const Card = ({ id }: any) => <div data-agent={id}><span>Waiting for CI</span></div>\n',
    )
    const resDataAgent = r.run(check.name)
    assert.equal(resDataAgent.status, 1, 'new file with data-agent={id} + "Waiting for" must fail')
    assert.match(resDataAgent.text, /sidebar-roster-card\.tsx:1: renders "Waiting for" text in an agent row or list/)

    // Non-false-positives: JSX apostrophe before // comment, non-list view with "Waiting for", and status-dot map
    r.write(
      'packages/ui-shell/src/terminal-os/sidebar-roster-card.tsx',
      [
        'export const Card = ({ id }: any) => <div data-agent={id}><span>Don\'t show wait text</span></div>',
        '// Row 3286: never render "Waiting for" in agent rows',
      ].join('\n') + '\n',
    )
    r.write(
      'packages/ui-shell/src/terminal-os/settings-cloud-account.tsx',
      'export const Cloud = () => <p>Waiting for your approval</p>\n',
    )
    r.write(
      'packages/ui-shell/src/terminal-os/phone-assistant-window.tsx',
      'const stateLabel = { waiting: "Waiting for you" }\nexport const W = () => <span>{stateLabel.waiting}</span>\n',
    )
    assert.equal(r.run(check.name).status, 0, 'JSX apostrophe before comment, non-list view, and status-dot map pass')
  } finally {
    r.dispose()
  }
})
