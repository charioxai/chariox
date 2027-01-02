// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ossPrefix, uiStyleSources } from '../lib/ui-style-sources.mjs'

// Write-time UI polish & token-range guard (UI_REFERENCE.md).
// Enforces minimum font sizes, minimum interactive icon/chevron sizes, WCAG AA contrast across every
// built-in theme token pair, visible control border contrast, preserved typographic weight hierarchy,
// and high-contrast selectable menu items.
const SHELL_STYLES = /^(?:apps\/web\/src|packages\/ui-shell\/src)\/terminal-os\/.*styles\.ts$/
const TEST = /\.test\.[cm]?[jt]sx?$/

const MIN_BASE_FONT_PX = 14
const MIN_SMALL_FONT_PX = 12
const MIN_ICON_PX = 14
const MIN_TEXT_CONTRAST = 4.5
const MIN_BORDER_CONTRAST = 1.6

function hexToRgb(hex) {
  const clean = hex.replace('#', '')
  const n = parseInt(clean.slice(0, 6), 16)
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255]
}

function luminance([r, g, b]) {
  const f = c => {
    const s = c / 255
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

export function contrastRatio(hexA, hexB) {
  const l1 = luminance(hexToRgb(hexA))
  const l2 = luminance(hexToRgb(hexB))
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)
}

function lineOf(text, index) {
  return text.slice(0, index).split('\n').length
}

function scanRegistry(registryPath, text, findings) {
  for (const m of text.matchAll(/\bglobal\(\s*"(ui-text|ui-text-small|nav-icon-size|nav-compact-icon-size|density-row|density-row-compact)"\s*,\s*"length"\s*,\s*"(\d+(?:\.\d+)?)px"\s*\)/g)) {
    const [, name, raw] = m
    const px = Number(raw)
    const line = lineOf(text, m.index)
    if (name === 'ui-text' && px < MIN_BASE_FONT_PX) {
      findings.push({ file: registryPath, line, what: `--ui-text default ${px}px is below ${MIN_BASE_FONT_PX}px minimum` })
    }
    if (name === 'ui-text-small' && px < MIN_SMALL_FONT_PX) {
      findings.push({ file: registryPath, line, what: `--ui-text-small default ${px}px is below ${MIN_SMALL_FONT_PX}px minimum` })
    }
    if ((name === 'nav-icon-size' || name === 'nav-compact-icon-size') && px < MIN_ICON_PX) {
      findings.push({ file: registryPath, line, what: `--${name} default ${px}px is below ${MIN_ICON_PX}px minimum` })
    }
    if (name === 'density-row' && px < 30) {
      findings.push({ file: registryPath, line, what: `--density-row default ${px}px is below 30px nav/row minimum` })
    }
    if (name === 'density-row-compact' && px < 28) {
      findings.push({ file: registryPath, line, what: `--density-row-compact default ${px}px is below 28px control minimum` })
    }
  }
}

function scanBuiltInThemes(builtInPath, text, findings) {
  const pairs = [
    ['ink', 'paper', MIN_TEXT_CONTRAST, 'text'],
    ['ink', 'panel', MIN_TEXT_CONTRAST, 'text'],
    ['ink', 'desktop', MIN_TEXT_CONTRAST, 'text'],
    ['ink', 'surface-selected', MIN_TEXT_CONTRAST, 'text'],
    ['muted', 'paper', MIN_TEXT_CONTRAST, 'muted text'],
    ['muted', 'panel', MIN_TEXT_CONTRAST, 'muted text'],
    ['muted', 'surface-selected', MIN_TEXT_CONTRAST, 'muted text'],
    ['action-label', 'action-fill', MIN_TEXT_CONTRAST, 'action button'],
    ['accent', 'panel', MIN_TEXT_CONTRAST, 'accent text'],
    ['danger', 'paper', MIN_TEXT_CONTRAST, 'danger text'],
    ['danger', 'panel', MIN_TEXT_CONTRAST, 'danger text'],
    ['line', 'panel', MIN_BORDER_CONTRAST, 'control border'],
  ]
  for (const m of text.matchAll(/id:\s*"([^"]+)"[\s\S]*?global:\s*\{([^}]+)\}/g)) {
    const [, themeId, body] = m
    const line = lineOf(text, m.index)
    const g = {}
    for (const kv of body.matchAll(/"([\w-]+)"\s*:\s*"(#[0-9a-fA-F]{6})"/g)) g[kv[1]] = kv[2]
    for (const [fg, bg, min, label] of pairs) {
      if (!g[fg] || !g[bg]) continue
      const ratio = contrastRatio(g[fg], g[bg])
      if (ratio < min) {
        findings.push({
          file: builtInPath,
          line,
          what: `theme "${themeId}" ${label} pair (${fg} ${g[fg]} on ${bg} ${g[bg]}) contrast ${ratio.toFixed(2)}:1 < ${min}:1`,
        })
      }
    }
  }
}

function scanShellStyles(file, text, findings) {
  // 1. Global font-weight flattening (`font-weight: 400 !important`) destroys heading/control hierarchy.
  for (const m of text.matchAll(/font-weight\s*:\s*400\s*!important/g)) {
    findings.push({ file, line: lineOf(text, m.index), what: 'global font-weight: 400 !important flattens heading and button hierarchy' })
  }
  // 2. Hardcoded sub-14px interactive button/nav/dropdown icons or chevrons (excludes tiny decorative dots/stars).
  for (const m of text.matchAll(/([^{}\n]*\.(?:workflow-settings-button|nav-row|prompt-setting|agents-filter)[^{}\n]*>\s*\.icon[^{}\n]*|settings-window\s*>\s*\.nav-row-primary\s+\.icon:last-child[^{}\n]*)\{([^}]*)\}/g)) {
    const [, sel, body] = m
    const w = /\bwidth\s*:\s*(\d+(?:\.\d+)?)px/.exec(body)
    if (w && Number(w[1]) < MIN_ICON_PX) {
      findings.push({ file, line: lineOf(text, m.index), what: `interactive icon/chevron (${sel.trim().slice(0, 60)}) is ${w[1]}px < ${MIN_ICON_PX}px minimum` })
    }
  }
  // 3. Selectable menu choices must use primary ink, not dimmed muted text.
  for (const m of text.matchAll(/\.agent-option-choice\s*\{([^}]*)\}/g)) {
    if (/\bcolor\s*:\s*var\(--muted\)/.test(m[1])) {
      findings.push({ file, line: lineOf(text, m.index), what: '.agent-option-choice uses var(--muted) instead of primary var(--ink)' })
    }
  }
  // 4. Raw font-size below 12px.
  for (const m of text.matchAll(/\bfont-size\s*:\s*(\d+(?:\.\d+)?)px/g)) {
    if (Number(m[1]) < MIN_SMALL_FONT_PX) {
      findings.push({ file, line: lineOf(text, m.index), what: `font-size ${m[1]}px is below ${MIN_SMALL_FONT_PX}px minimum` })
    }
  }
}

export default {
  name: 'ui-polish-tokens',
  ratchet: 'none',
  rule: 'UI_REFERENCE.md: base font >= 14px, sub font >= 12px, interactive icons/chevrons >= 14px, WCAG AA contrast (>= 4.5:1 text, >= 1.6:1 borders), preserved typographic hierarchy',
  rootFix: 'update the token default in registry.ts / built-in.ts or the shared component rule in styles',
  scan(ctx) {
    const findings = []
    const prefix = ossPrefix(ctx)
    const registryPath = prefix + 'packages/terminal-os-model/src/tokens/registry.ts'
    const builtInPath = prefix + 'packages/terminal-os-model/src/themes/built-in.ts'
    const reg = ctx.read(registryPath)
    if (reg === null) {
      findings.push({ file: registryPath, line: 1, what: `missing token registry ${registryPath} (ui-polish-tokens cannot silently skip)` })
    } else {
      scanRegistry(registryPath, reg, findings)
    }
    const themes = ctx.read(builtInPath)
    if (themes === null) {
      findings.push({ file: builtInPath, line: 1, what: `missing built-in themes ${builtInPath} (ui-polish-tokens cannot silently skip)` })
    } else {
      scanBuiltInThemes(builtInPath, themes, findings)
    }
    let scanned = 0
    for (const { file, text } of uiStyleSources(ctx, SHELL_STYLES, TEST)) {
      scanned++
      scanShellStyles(file, text, findings)
    }
    if (scanned === 0) {
      findings.push({ file: 'scripts/checks/ui-polish-tokens.mjs', line: 1, what: 'ui-polish-tokens scanned 0 shell style files (check scope/paths; a rule may never silently scan nothing)' })
    }
    return findings
  },
}
