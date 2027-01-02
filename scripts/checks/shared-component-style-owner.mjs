// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: a shared component's shape is set only in its own style file.
// First component: the agent row (.room-agent-* / .agents-item / .agents-row).
// Any added CSS rule outside the component's own style file(s) that restyles it is refused.
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'

const TEST_RE = /(?:\.test\.|\.spec\.|\/__tests__\/|\/test-support\/|\/__mocks__\/)/
const STYLE_FILE_RE = /(?:styles\.ts|\/styles\/.+\.ts)$/

export const SHARED_COMPONENTS = [
  {
    name: 'agent row',
    selectorRe: /\.(?:room-agent-(?:item|row|content|primary|secondary|state|menu-trigger|worktree|provider|route)|agents-(?:item|row))(?![\w-])/,
    owners: new Set([
      'packages/ui-shell/src/terminal-os/prototype-styles.ts',
      'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-styles.ts',
      'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-more-styles.ts',
      'packages/ui-shell/src/terminal-os/agents-panel/agents-panel-usage-styles.ts',
      'packages/ui-shell/src/terminal-os/phone-shell-styles.ts',
      'packages/ui-shell/src/terminal-os/phone-assistant-styles.ts',
    ]),
    rootFix: 'use the shared agent row as-is or update its own style file (agents-panel-styles.ts or prototype-styles.ts) instead of restyling it in another style file',
  },
]

function isStyleFile(file, cloud, excluded) {
  if (TEST_RE.test(file) || !STYLE_FILE_RE.test(file)) return false
  if (cloud) return file.startsWith('apps/web/src/') && !excluded.has(file)
  return file.startsWith('packages/ui-shell/src/') || file.startsWith('apps/ui/src/')
}

// Strip /* ... */ across the full file while preserving line numbers, then strip // line comments.
function stripCommentsByLine(fileText) {
  return fileText
    .replace(/\/\*[\s\S]*?\*\//g, match => match.replace(/[^\n]/g, ''))
    .split('\n')
    .map(line => line.replace(/\/\/.*$/, ''))
}

export default {
  name: 'shared-component-style-owner',
  ratchet: 'diff',
  rule: 'row 1600: a shared component is styled only in its own style file (first: the agent row)',
  rootFix: SHARED_COMPONENTS[0].rootFix,
  scan(ctx) {
    if (!ctx.base) return []
    const cloud = isCloudRepo(ctx)
    const excluded = cloud ? excludedWebSources(ctx) : new Set()
    const findings = []
    for (const [file, changes] of ctx.diff()) {
      if (!isStyleFile(file, cloud, excluded)) continue
      const text = ctx.read(file)
      const strippedLines = text === null ? null : stripCommentsByLine(text)
      for (const component of SHARED_COMPONENTS) {
        if (component.owners.has(file)) continue
        for (const change of changes) {
          if (change.sign !== '+') continue
          const code = strippedLines ? (strippedLines[change.line - 1] ?? '') : change.text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/.*$/, '')
          const match = component.selectorRe.exec(code)
          if (!match) continue
          findings.push({
            file,
            line: change.line,
            what: `restyles shared ${component.name} (${match[0]}) outside its own style file`,
          })
        }
      }
    }
    return findings
  },
}
