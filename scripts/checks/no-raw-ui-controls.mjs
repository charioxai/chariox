// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 1600 / 2626: raw HTML form and button controls (<button>, <input>, <select>, <textarea>)
// live ONLY in packages/ui-shell/src/design-system/. Every raw control outside design-system is
// parsed with the TypeScript compiler AST (no regex/text search) and counted against a shrink-only
// per-folder cap (no file list). A new raw control fails; when a folder hits 0 its cap is deleted.
import path from 'node:path'
import ts from 'typescript'
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'

const RAW_TAGS = new Set(['button', 'input', 'select', 'textarea'])
const DS_PREFIX = 'packages/ui-shell/src/design-system/'
const TEST_RE = /(?:\.test\.|\.spec\.|\/__tests__\/|\/test-support\/|\/__mocks__\/)/
const JSX_EXT = /\.(?:tsx|jsx)$/

export function scanRawUiControlsInSource(filePath, text) {
  const kind = filePath.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.JSX
  const sf = ts.createSourceFile(filePath, text, ts.ScriptTarget.Latest, true, kind)
  const hits = []
  function visit(node) {
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      const tag = node.tagName.getText(sf)
      if (RAW_TAGS.has(tag)) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1
        hits.push({ line, tag })
      }
    }
    ts.forEachChild(node, visit)
  }
  visit(sf)
  return hits
}

export default {
  name: 'no-raw-ui-controls',
  why: 'existing raw controls outside design-system before this rule; replaced with shared design-system primitives in batches',
  rule: 'rows 1600/2626: raw <button>, <input>, <select>, and <textarea> controls live only in packages/ui-shell/src/design-system/ (one shrink-only total per folder, no file list)',
  rootFix: 'use a shared control from packages/ui-shell/src/design-system/ (or add the missing shared primitive there) instead of a raw HTML control',
  scan(ctx) {
    const cloud = isCloudRepo(ctx)
    const excluded = cloud ? excludedWebSources(ctx) : new Set()
    const findings = []
    let scanned = 0
    for (const file of ctx.files) {
      if (!JSX_EXT.test(file) || TEST_RE.test(file)) continue
      if (cloud) {
        if (!file.startsWith('apps/web/src/') || excluded.has(file)) continue
      } else {
        if (!file.startsWith('packages/ui-shell/src/') && !file.startsWith('apps/ui/src/')) continue
        if (file.startsWith(DS_PREFIX)) continue
      }
      const text = ctx.read(file)
      if (text === null) continue
      scanned++
      const folder = path.posix.dirname(file)
      const base = path.posix.basename(file)
      for (const { line, tag } of scanRawUiControlsInSource(file, text)) {
        // Keyed strictly by folder (not file) so scripts/checks/no-raw-ui-controls.allow.json holds one total per folder.
        findings.push({
          file: folder,
          line,
          what: `${base}:${line}: raw <${tag}> outside packages/ui-shell/src/design-system/`,
        })
      }
    }
    if (scanned === 0) {
      findings.push({
        file: 'scripts/checks/no-raw-ui-controls.mjs',
        line: 1,
        what: 'no-raw-ui-controls scanned 0 UI JSX/TSX files (check scope/paths; a rule may never silently scan nothing)',
      })
    }
    return findings
  },
}
