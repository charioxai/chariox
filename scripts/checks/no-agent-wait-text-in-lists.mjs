// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3286: no text of what an agent waits for in any list or row of agents.
// Only the agent's own pane (row 2725: agent-pane.tsx, pane-activity.tsx) may render wait-reason text.
// Blocks importing/calling waitingForText or roomAgentWaitText, using data-agent-wait or agents-wait-line
// in any UI file outside the agent's own pane, and blocks literal "Waiting for" text (including tooltips)
// in any file that draws an agent row or list.
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'

const TEST_RE = /(?:\.test\.|\.spec\.|\/__tests__\/|\/test-support\/|\/__mocks__\/)/
const CODE_EXT = /\.(?:ts|tsx|js|jsx)$/

// Only the agent's own pane (row 2725) and the delete-agent confirmation warning dialog may show what an agent waits for.
const ALLOWED_PANE_FILES = new Set([
  'packages/ui-shell/src/terminal-os/agent-pane.tsx',
  'packages/ui-shell/src/terminal-os/pane-activity.tsx',
  'packages/ui-shell/src/terminal-os/delete-agent-confirm.tsx',
])

// Files known to draw agent rows or lists (plus dynamic detection below for any new file).
const AGENT_LIST_PATH_RE = /(?:\/agents-panel\/|\/agents-panel-slot\.tsx$|\/room-agent-(?:rows|line|menu)\.tsx$|\/sub-agent(?:s-stripe|-ui)\.tsx$|\/assistants\/(?:assistants-window|assistant-thread)\.tsx$|\/phone-assistant-(?:window|host)\.tsx$|\/app-view-agent-pane-view\.tsx$|\/use-app-agent-pick\.tsx$)/

// Any UI file rendering agent-list DOM markers is also treated as an agent list/row file,
// catching brand-new files added under any name.
const AGENT_LIST_MARKER_RE = /(?:\b(?:room-agent-item|room-agent-row|agents-item|agents-row|data-sub-agent|data-room-agent)\b|\b(?:data-agent|data-assistant)=)/

// Cause-based ban: no UI file outside ALLOWED_PANE_FILES may touch the wait-text helpers or DOM markers.
const WAIT_HELPER_RE = /\b(?:waitingForText|roomAgentWaitText|waitReasonText|waitSentence)\b|data-agent-wait|\bagents-wait-line\b/

// Literal "Waiting for" text in agent rows/lists (inline text, strings, template literals, or tooltips).
const WAITING_FOR_LITERAL_RE = /Waiting for\b/
// Status-dot spoken label for the 6-state AgentStatus map (not a wait-reason sentence).
const STATUS_DOT_LABEL_RE = /\bwaiting:\s*["']Waiting for you["']/

function inScope(file, cloud, excluded) {
  if (!CODE_EXT.test(file) || TEST_RE.test(file)) return false
  if (ALLOWED_PANE_FILES.has(file)) return false
  if (cloud) return file.startsWith('apps/web/src/') && !excluded.has(file)
  return file.startsWith('packages/ui-shell/src/') || file.startsWith('apps/ui/src/')
}

// Strip /* ... */ and // comments while preserving line numbers and keeping string literals (e.g. https://) intact.
function stripCommentsByLine(fileText) {
  const out = []
  let quote = null
  let inBlock = false
  let inLine = false
  for (let i = 0; i < fileText.length; i++) {
    const ch = fileText[i]
    const next = fileText[i + 1]
    if (inBlock) {
      if (ch === '*' && next === '/') { inBlock = false; i++; continue }
      if (ch === '\n') out.push('\n')
      continue
    }
    if (inLine) {
      if (ch === '\n') { inLine = false; out.push('\n') }
      continue
    }
    if (quote) {
      out.push(ch)
      if (ch === '\\' && next !== undefined) { out.push(next); i++; continue }
      // Single/double quotes cannot span unescaped newlines in JS; resetting avoids JSX apostrophes (e.g. Don't) swallowing later // comments.
      if (ch === quote || (ch === '\n' && quote !== '`')) quote = null
      continue
    }
    if (ch === '/' && next === '*') { inBlock = true; i++; continue }
    if (ch === '/' && next === '/') { inLine = true; i++; continue }
    if (ch === '"' || ch === "'" || ch === '`') quote = ch
    out.push(ch)
  }
  return out.join('').split('\n')
}

export default {
  name: 'no-agent-wait-text-in-lists',
  ratchet: 'none',
  rule: 'row 3286: no text of what an agent waits for in any list or row of agents (only the agent pane is allowed, row 2725)',
  rootFix: 'remove waitingForText, roomAgentWaitText, waitReasonText, waitSentence, data-agent-wait, agents-wait-line, and "Waiting for" text (including tooltips) from agent rows/lists; show wait details only inside the agent pane (pane-activity.tsx / agent-pane.tsx)',
  scan(ctx) {
    const cloud = isCloudRepo(ctx)
    const excluded = cloud ? excludedWebSources(ctx) : new Set()
    const findings = []
    let scanned = 0
    for (const file of ctx.files) {
      if (!inScope(file, cloud, excluded)) continue
      const text = ctx.read(file)
      if (text === null) continue
      scanned++
      const lines = stripCommentsByLine(text)
      const stripped = lines.join('\n')
      const isAgentList = AGENT_LIST_PATH_RE.test(file) || AGENT_LIST_MARKER_RE.test(stripped)

      for (let i = 0; i < lines.length; i++) {
        const line = lines[i]
        const helperMatch = WAIT_HELPER_RE.exec(line)
        if (helperMatch) {
          findings.push({
            file,
            line: i + 1,
            what: `uses ${helperMatch[0]} outside the agent pane; wait-reason text is forbidden in agent lists`,
          })
          continue
        }
        if (isAgentList && WAITING_FOR_LITERAL_RE.test(line) && !STATUS_DOT_LABEL_RE.test(line)) {
          findings.push({
            file,
            line: i + 1,
            what: 'renders "Waiting for" text in an agent row or list (including tooltips)',
          })
        }
      }
    }
    if (scanned === 0) {
      findings.push({
        file: cloud ? 'apps/web/src' : 'packages/ui-shell/src',
        line: 1,
        what: 'no UI source files were scanned; check scope configuration',
      })
    }
    return findings
  },
}
