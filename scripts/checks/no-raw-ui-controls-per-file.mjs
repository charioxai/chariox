// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: compared with the merge base, no single UI file may gain raw HTML controls
// (<button>, <input>, <select>, <textarea>) outside packages/ui-shell/src/design-system/.
// Closes the folder-total loophole where deleting raw controls in one file masked adding new ones in another.
import { gitOut } from '../lib/ratchet.mjs'
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'
import { scanRawUiControlsInSource } from './no-raw-ui-controls.mjs'

const DS_PREFIX = 'packages/ui-shell/src/design-system/'
const TEST_RE = /(?:\.test\.|\.spec\.|\/__tests__\/|\/test-support\/|\/__mocks__\/)/
const JSX_EXT = /\.(?:tsx|jsx)$/

function inScope(file, cloud, excluded) {
  if (!JSX_EXT.test(file) || TEST_RE.test(file)) return false
  if (cloud) return file.startsWith('apps/web/src/') && !excluded.has(file)
  if (!file.startsWith('packages/ui-shell/src/') && !file.startsWith('apps/ui/src/')) return false
  return !file.startsWith(DS_PREFIX)
}

function renamedFromMap(root, base) {
  const map = new Map()
  let out
  try {
    out = gitOut(root, 'diff', '--find-renames', '--name-status', '-z', base, '--')
  } catch {
    return map
  }
  const parts = out.split('\0')
  for (let i = 0; i < parts.length; i++) {
    const status = parts[i]
    if (!status) continue
    if (status.startsWith('R') || status.startsWith('C')) {
      const oldPath = parts[++i]
      const newPath = parts[++i]
      if (status.startsWith('R') && oldPath && newPath) map.set(newPath, oldPath)
    } else {
      i++
    }
  }
  return map
}

export default {
  name: 'no-raw-ui-controls-per-file',
  ratchet: 'diff',
  rule: 'row 1600: compared with main, no single file may gain raw <button>, <input>, <select>, or <textarea> controls outside packages/ui-shell/src/design-system/',
  rootFix: 'use a shared control from packages/ui-shell/src/design-system/ (or add the missing shared primitive there) instead of adding a raw HTML control',
  scan(ctx) {
    if (!ctx.base) return []
    const cloud = isCloudRepo(ctx)
    const excluded = cloud ? excludedWebSources(ctx) : new Set()
    const renames = renamedFromMap(ctx.root, ctx.base)
    const findings = []
    for (const [file, changes] of ctx.diff()) {
      if (!inScope(file, cloud, excluded)) continue
      const currentText = ctx.read(file)
      if (currentText === null) continue
      const currentHits = scanRawUiControlsInSource(file, currentText)
      const basePath = renames.get(file) ?? file
      const baseText = ctx.readAtBase(basePath)
      const baseHits = baseText === null ? [] : scanRawUiControlsInSource(basePath, baseText)
      if (currentHits.length <= baseHits.length) continue
      const delta = currentHits.length - baseHits.length
      const addedLines = new Set(changes.filter(c => c.sign === '+').map(c => c.line))
      const addedHits = currentHits.filter(hit => addedLines.has(hit.line))
      const reported = addedHits.length > 0 ? addedHits.slice(0, delta) : currentHits.slice(-delta)
      for (const hit of reported) {
        findings.push({
          file,
          line: hit.line,
          what: `adds raw <${hit.tag}> control (${currentHits.length} vs ${baseHits.length} on base) outside packages/ui-shell/src/design-system/`,
        })
      }
    }
    return findings
  },
}
