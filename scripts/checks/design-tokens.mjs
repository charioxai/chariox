// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import fs from 'node:fs'
import path from 'node:path'
import { ossPrefix, uiStyleSources } from '../lib/ui-style-sources.mjs'

// The shell's design is one token system. Style code reads design values only through the
// registry's tokens (packages/terminal-os-model/src/tokens/registry.ts) and stacking only through
// its layer constants: a colour, px length, font family, cursor, shadow, duration or z-index
// written as a literal, a var() of a name the registry does not hold, or a design literal in a
// React style={{}} is red. Positions computed at run time stay allowed (`${x}px`, left/top).
const SCOPE = /^(?:apps\/web\/src|packages\/ui-shell\/src|apps\/ui\/src)\/.*\.(?:ts|tsx)$/
const TEST = /(?:\.test\.|\.spec\.|\/__tests__\/|test-support)/

// Custom properties set by code at run time to a computed value (a measured size, a progress, a position): not design.
export const RUNTIME = new Set([
  // The composer measures growth as lines wrap, and the phone measures both insets from the visible controls.
  '--prompt-grown', '--reload-notice-left', '--reload-notice-right',
  // The kiosk measures the status inset and remaining viewport. The prompt reserve and keyboard inset follow measured heights.
  '--phone-status-height', '--phone-content-height', '--phone-prompt-reserve', '--phone-keyboard-inset',
  // The Prompt bar's measured height and its distance from the bottom, which a floating window follows.
  '--phone-prompt-height', '--phone-prompt-bottom',
  // How far the fingers moved and scaled a Browser page on the phone.
  '--page-zoom',
  '--depth', '--shot-w', '--shot-h', '--indent', '--line-index', '--terminal-app-sidebar-width', '--ds-badge-sweep-width', '--context-meter-percent',
  '--freeform-turn-body-height', '--freeform-working-sweep-width', '--hd', '--hl', '--session-label-ch', '--redacted-ch', '--session-picker-session-width',
  '--workflow-console-log-percent', '--workflow-console-trace-percent', '--skin-page', '--skin-scheme', '--skin-ink', '--skin-muted', '--skin-line',
  // Runtime-measured layout, progress, count, indent, keyboard inset, mirror viewport, and per-provider icon URL inputs set by JS.
  '--context-used', '--rows', '--canvas-rows', '--canvas-column-width', '--view-size', '--terminal-keyboard',
  '--mirror-frame-width', '--mirror-frame-height', '--provider-mark-url', '--i',
])

// React style keys whose number is a design length (React adds px); positions and sizes computed from layout are left alone.
const DESIGN_KEYS = /^(?:fontSize|lineHeight|letterSpacing|gap|rowGap|columnGap|borderRadius|borderWidth|outlineWidth|(?:padding|margin)(?:Top|Right|Bottom|Left|Block|Inline)?)$/

const COLOUR = /#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(/g
const PX = /(?<![\w$.-])(?!0+(?:\.0+)?px)\d*\.?\d+px\b/g
const DURATION = /(?<![\w$.-])\d*\.?\d+m?s\b/g
const KEEP = /^(?:var\(|inherit\b|initial\b|unset\b|revert\b|none\b)/
const CURSOR = /^\s*["']?(url\(|default|context-menu|help|pointer|progress|wait|cell|crosshair|text|vertical-text|alias|copy|move|no-drop|not-allowed|grab|grabbing|all-scroll|(?:col|row|[nesw]|ne|nw|se|sw|ew|ns|nesw|nwse)-resize|zoom-in|zoom-out)(?![\w-])/

/** The registry's layer token names (`--z-*`), read from `export const layers`. */
export function registryLayerNames(text) {
  const names = new Set()
  const block = /export const layers\s*=\s*\{([^}]*)\}/.exec(text)
  if (block) for (const m of block[1].matchAll(/"([\w-]+)"\s*:/g)) names.add(`--${m[1]}`)
  return names
}

/** The registry's declared runtime/contextual CSS property names, read from `export const runtimeProperties`. */
export function registryRuntimeNames(text) {
  const names = new Set()
  const block = /export const runtimeProperties\s*=\s*\[([\s\S]*?)\]/.exec(text)
  if (block) for (const m of block[1].matchAll(/"([\w-]+)"/g)) names.add(`--${m[1]}`)
  return names
}

/** The registry's token names, layer constants, fixed structural constants, and declared runtime properties, read from its source. */
export function registryNames(text) {
  const names = new Set([...registryLayerNames(text), ...registryRuntimeNames(text)])
  for (const m of text.matchAll(/\b(?:global|component)\(\s*"([\w-]+)"/g)) names.add(`--${m[1]}`)
  for (const m of text.matchAll(/\bservice\(\s*"[\w-]+"\s*,\s*"([\w-]+)"/g)) names.add(`--${m[1]}`)
  const block = /export const structure\s*=\s*\{([^}]*)\}/.exec(text)
  if (block) for (const m of block[1].matchAll(/"([\w-]+)"\s*:/g)) names.add(`--${m[1]}`)
  return names
}

/** The text with comments blanked (offsets kept): `/* … *\/` anywhere and `//` comments that start a line or follow whitespace. */
function withoutComments(text) {
  let out = text.replace(/\/\*[\s\S]*?\*\//g, m => m.replace(/[^\n]/g, ' '))
  out = out.replace(/(^|[ \t])\/\/[^\n]*/gm, (m, lead) => lead + ' '.repeat(m.length - lead.length))
  return out
}

/** [from, to) spans of every `style={{ … }}` in a .tsx file. */
function styleSpans(text) {
  const spans = []
  for (const m of text.matchAll(/style=\{\{/g)) {
    let depth = 2, j = m.index + m[0].length
    while (j < text.length && depth > 0) { if (text[j] === '{') depth++; else if (text[j] === '}') depth--; j++ }
    spans.push([m.index, j])
  }
  return spans
}

/** What is wrong in one CSS declaration `property: value`, or in a React style entry. */
function declarationFindings(property, value, inStyle = false, layerNames = null) {
  const found = []
  const prop = property.toLowerCase()
  if (prop === 'z-index' || (inStyle && prop === 'zindex')) {
    const n = /^\s*["']?(-?\d+)/.exec(value)
    if (n) { found.push(`a z-index literal (${n[1]})`); return found }
    if (/\bcalc\s*\(/i.test(value)) { found.push(`z-index arithmetic (${value.trim()}) is forbidden; use one bare layer token`); return found }
    if (!inStyle) {
      const stripped = value.trim().replace(/^["'`]|["'`]$/g, '').replace(/\s*!important\s*$/i, '').trim()
      if (stripped !== '$' && !stripped.includes('${') && !/^(?:auto|inherit|initial|unset|revert)$/i.test(stripped)) {
        const bare = /^var\(\s*(--[\w-]+)\s*\)$/.exec(stripped)
        if (!bare || (layerNames && layerNames.size > 0 && !layerNames.has(bare[1]))) {
          found.push(`z-index (${stripped}) must use a bare layer token from layers`)
        }
      }
    }
    return found
  }
  if (prop === 'cursor') { const c = CURSOR.exec(value); if (c) found.push(`a cursor literal (${c[1]})`); return found }
  if (prop === 'box-shadow' || (inStyle && prop === 'boxshadow')) { if (!KEEP.test(value.trim().replace(/^["']/, ''))) found.push('a box-shadow literal'); return found }
  if (prop === 'font-family' || (inStyle && prop === 'fontfamily') || (prop === 'font' && /["']|\b(?:serif|sans-serif|monospace|system-ui)\b/.test(value))) {
    if (!KEEP.test(value.trim().replace(/^["']/, ''))) found.push('a font-family literal'); return found
  }
  if (/^(?:transition|animation)(?:-duration|-delay)?$/.test(prop) || (inStyle && /^(?:transition|animation)(?:duration|delay)?$/.test(prop))) {
    for (const d of value.matchAll(DURATION)) found.push(`a duration literal (${d[0]})`)
  }
  for (const c of value.matchAll(COLOUR)) found.push(`a colour literal (${c[0].slice(0, 12)})`)
  for (const p of value.matchAll(PX)) found.push(`a px length literal (${p[0]})`)
  return found
}

export default {
  name: 'design-tokens',
  ratchet: 'none',
  rule: 'rows 1600/2626: style code reads design values only through the token registry (packages/terminal-os-model/src/tokens/registry.ts)',
  rootFix: 'use the registry token for the value (add one to the registry when none fits) or the layer constant for a z-index; a position computed at run time stays as it is',
  scan(ctx) {
    const findings = []
    const prefix = ossPrefix(ctx)
    const registryPath = prefix + 'packages/terminal-os-model/src/tokens/registry.ts'
    const registryRaw = ctx.read(registryPath)
    if (registryRaw === null) {
      findings.push({ file: registryPath, line: 1, what: `missing token registry ${registryPath} (design-tokens cannot silently skip)` })
    }
    const registryText = registryRaw ?? ''
    const layerNames = registryLayerNames(registryText)
    const runtimeNames = registryRuntimeNames(registryText)
    const known = new Set([...registryNames(registryText), ...RUNTIME])
    const sources = [...uiStyleSources(ctx, SCOPE, TEST)]
    if (sources.length === 0) {
      findings.push({ file: 'scripts/checks/design-tokens.mjs', line: 1, what: 'design-tokens scanned 0 UI style files (check scope/paths; a rule may never silently scan nothing)' })
      return findings
    }
    for (const { file, text: raw } of sources) {
      const text = withoutComments(raw).replace(/\brootMargin\s*:\s*(['"])[^'"]*\1/g, m => ' '.repeat(m.length))
      const lineOf = at => text.slice(0, at).split('\n').length
      const spans = file.endsWith('.tsx') ? styleSpans(text) : []
      const inStyle = at => spans.some(([from, to]) => at >= from && at < to)
      const add = (at, what) => findings.push({ file, line: lineOf(at), what: inStyle(at) ? `${what} in style={{}}` : what })
      // CSS declarations (in style templates and strings) and object entries: `property: value` up to ; { } or a line end.
      for (const m of text.matchAll(/(?<=^|[\s;{(,])(-{0,2}[a-zA-Z][\w-]*)\s*:\s*([^;{}\n]*)/gm)) {
        if (inStyle(m.index)) continue
        const lineStart = text.lastIndexOf('\n', m.index) + 1
        const lead = text.slice(lineStart, m.index)
        if (/@(?:media|container)\b[^;{]*\(\s*$/.test(lead)) continue
        const [, property, value] = m
        if (property.toLowerCase() === 'font-family' && /@font-face\s*\{[^}]*$/.test(text.slice(Math.max(0, m.index - 200), m.index))) continue
        for (const what of declarationFindings(property, value, false, layerNames)) add(m.index + m[0].indexOf(value), what)
      }
      // CSS does not allow var() inside @media or @container size conditions (only @container style(...)).
      for (const m of text.matchAll(/@(?:media|container)\b([^{;\n]*)/g)) {
        const cond = m[1]
        for (const v of cond.matchAll(/\bvar\(\s*--[\w-]+/g)) {
          if (!/\bstyle\s*\([^)]*$/.test(cond.slice(0, v.index))) {
            add(m.index + m[0].indexOf(cond) + v.index, 'var() is invalid inside @media/@container size queries')
          }
        }
      }
      // A React style={{}}: one entry per `key: value`, up to the next comma or brace.
      for (const [from, to] of spans) {
        const body = text.slice(from, to)
        for (const m of body.matchAll(/(?<=[{,\s])("[^"]+"|'[^']+'|[A-Za-z][\w-]*)\s*:\s*([^,{}]*)/g)) {
          const property = m[1].replace(/^["']|["']$/g, ''), value = m[2], at = from + m.index + m[0].indexOf(value)
          for (const what of declarationFindings(property, value, true, layerNames)) add(at, what)
          if (DESIGN_KEYS.test(property) && /^\s*\d*\.?\d+\s*$/.test(value) && !/^\s*0+\s*$/.test(value)) add(at, `a length literal (${property}: ${value.trim()})`)
        }
      }
      for (const m of text.matchAll(/var\(\s*(--[\w-]+)/g)) if (!known.has(m[1])) add(m.index, `var(${m[1]}) is not a registry token`)
    }
    if (runtimeNames.size > 0) {
      const modelTexts = []
      const modelRoot = ctx.root ? path.join(ctx.root, prefix + 'packages/terminal-os-model/src') : null
      if (modelRoot && fs.existsSync(modelRoot)) {
        const walkModel = dir => {
          for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
            const full = path.join(dir, e.name)
            if (e.isDirectory()) walkModel(full)
            else if (/\.(?:ts|tsx)$/.test(e.name) && !TEST.test(e.name) && !full.endsWith('/tokens/registry.ts')) modelTexts.push(fs.readFileSync(full, 'utf8'))
          }
        }
        walkModel(modelRoot)
      }
      const corpus = [...sources.map(s => s.text), ...modelTexts].join('\n')
      const regLine = Math.max(1, registryText.slice(0, Math.max(0, registryText.indexOf('export const runtimeProperties'))).split('\n').length)
      for (const name of runtimeNames) {
        const esc = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
        const isSet = new RegExp(`(?:${esc}\\s*:|["']${esc}["']\\s*[:,]|setProperty\\(\\s*["']${esc}["'])`).test(corpus)
        const isRead = new RegExp(`(?:var\\(\\s*${esc}\\b|getPropertyValue\\(\\s*["']${esc}["'])`).test(corpus)
        if (!isSet) findings.push({ file: registryPath, line: regLine, what: `runtime property ${name} is never set in UI code` })
        if (!isRead) findings.push({ file: registryPath, line: regLine, what: `runtime property ${name} is never read in UI code` })
      }
    }
    return findings
  },
}
