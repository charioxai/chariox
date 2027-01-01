// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 1600 / 2626: prevents old hardcoded colour exceptions from hiding inside palette definition
// modules (diagram-palette.ts structural/status hexes that ignore the active skin, single-use
// non-light-flipping greys in neutralPagePalette, and dark-only neutralPagePalette.dark.* reads
// outside the base token sheets). Shrink-only so follow-up cleanup brings all of them to zero.
import ts from 'typescript'
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'

const DIAGRAM_PALETTE = 'packages/terminal-os-model/src/themes/diagram-palette.ts'
const STATIC_NEUTRAL_KEYS = new Set(['accentNeutral', 'sendBg', 'syntaxKeyword'])
const HEX_LITERAL = /^#[0-9a-fA-F]{3,8}$/
const TEST_RE = /(?:\.test\.|\.spec\.|\/__tests__\/|\/test-support\/)/
const UI_PREFIXES = ['packages/ui-shell/src/', 'apps/ui/src/', 'apps/web/src/']
const BASE_TOKEN_SHEETS = /^(?:packages\/ui-shell\/src|apps\/web\/src)\/styles\/tokens\//

function scanDiagramPalette(file, text, findings) {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
  function visit(node) {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && (node.name.text === 'light' || node.name.text === 'dark') && node.initializer && ts.isObjectLiteralExpression(node.initializer)) {
      for (const prop of node.initializer.properties) {
        if (!ts.isPropertyAssignment(prop)) continue
        const name = ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name) ? prop.name.text : null
        // Categorical pie/git slice hues have no base registry equivalent; structural/status keys duplicate theme tokens.
        if (!name || name === 'slices') continue
        if (ts.isStringLiteral(prop.initializer) && HEX_LITERAL.test(prop.initializer.text)) {
          const line = sf.getLineAndCharacterOfPosition(prop.getStart(sf)).line + 1
          findings.push({
            file,
            line,
            what: `hardcoded theme-bypass diagram colour ${node.name.text}.${name} (${prop.initializer.text}) ignores the active skin`,
          })
        }
      }
    }
    ts.forEachChild(node, visit)
  }
  visit(sf)
}

function scanNeutralPaletteUses(file, text, findings) {
  if (!text.includes('neutralPagePalette')) return
  const kind = file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind)
  const inBaseTokenSheet = BASE_TOKEN_SHEETS.test(file)
  const paletteNames = new Set(['neutralPagePalette'])
  for (const stmt of sf.statements) {
    if (!ts.isImportDeclaration(stmt) || !stmt.importClause?.namedBindings || !ts.isNamedImports(stmt.importClause.namedBindings)) continue
    for (const spec of stmt.importClause.namedBindings.elements) {
      if ((spec.propertyName ?? spec.name).text === 'neutralPagePalette') {
        paletteNames.add(spec.name.text)
      }
    }
  }
  function visit(node) {
    if (ts.isPropertyAccessExpression(node)) {
      // neutralPagePalette.{accentNeutral,sendBg,syntaxKeyword}: single-use non-light-flipping grey constants.
      if (ts.isIdentifier(node.expression) && paletteNames.has(node.expression.text) && STATIC_NEUTRAL_KEYS.has(node.name.text)) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1
        findings.push({
          file,
          line,
          what: `non-theme-following static grey neutralPagePalette.${node.name.text} does not adapt in light mode`,
        })
      }
      // neutralPagePalette.{dark,light}.* outside styles/tokens/: hardcoded polarity bypass (e.g. dom-raster dark-only placeholder).
      if (
        !inBaseTokenSheet &&
        ts.isPropertyAccessExpression(node.expression) &&
        ts.isIdentifier(node.expression.expression) &&
        paletteNames.has(node.expression.expression.text) &&
        (node.expression.name.text === 'dark' || node.expression.name.text === 'light')
      ) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1
        findings.push({
          file,
          line,
          what: `polarity-locked colour neutralPagePalette.${node.expression.name.text}.${node.name.text} used outside base token sheets`,
        })
      }
    }
    ts.forEachChild(node, visit)
  }
  visit(sf)
}

export default {
  name: 'no-static-palette-exceptions',
  why: 'existing theme-bypass colours moved into diagram-palette.ts / neutral-palette.ts; replaced with active theme tokens in batches',
  rule: 'rows 1600/2626: palette definition modules may not hold single-use or non-theme-following colours that duplicate active skin tokens',
  rootFix: 'derive structural/status diagram colours and UI placeholders from the active theme tokens (var(--text), var(--muted), var(--panel), var(--line), var(--danger))',
  scan(ctx) {
    const cloud = isCloudRepo(ctx)
    const excluded = cloud ? excludedWebSources(ctx) : new Set()
    const findings = []
    let scanned = 0
    if (!cloud && ctx.files.includes(DIAGRAM_PALETTE)) {
      const text = ctx.read(DIAGRAM_PALETTE)
      if (text !== null) {
        scanned++
        scanDiagramPalette(DIAGRAM_PALETTE, text, findings)
      }
    }
    for (const file of ctx.files) {
      if (!/\.(?:ts|tsx)$/.test(file) || TEST_RE.test(file)) continue
      if (excluded.has(file)) continue
      if (!UI_PREFIXES.some(prefix => file.startsWith(prefix))) continue
      const text = ctx.read(file)
      if (text === null) continue
      scanned++
      scanNeutralPaletteUses(file, text, findings)
    }
    if (scanned === 0) {
      findings.push({
        file: 'scripts/checks/no-static-palette-exceptions.mjs',
        line: 1,
        what: 'no-static-palette-exceptions scanned 0 UI/palette files (check scope/paths; a rule may never silently scan nothing)',
      })
    }
    return findings
  },
}
