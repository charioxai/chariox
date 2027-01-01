// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1257 / 2626: CI type-scale gate over UI sources in OSS (packages/ui-shell/src, apps/ui/src)
// and Cloud (apps/web/src + pinned oss-ui/packages/ui-shell/src). Enforces the approved Body /
// Secondary / Caption, shared Prose (markdown/math), shared Display (4 steps), and registry
// phoneTypeScale scales (>= 12px floor), blocks sub-12px tokens, blocks --ap-* leaks outside
// terminal-os/, and blocks raw px/calc/em/rem and static inline fontSize literals. Zero exceptions.
import { ossPrefix, uiStyleSources } from '../lib/ui-style-sources.mjs'

const SCOPE = /^(?:apps\/web\/src|packages\/ui-shell\/src|apps\/ui\/src)\/.*\.(?:ts|tsx|css)$/
const SKIP = /(?:\.test\.tsx?$|\.d\.ts$)/

const FORBIDDEN_SUB12_TOKENS = new Set([
  'var(--ap-chrome)',
  'var(--ap-chrome-small)',
  'var(--ap-kind)',
])

/** Read approved prose/display CSS tokens and phoneTypeScale font-size keys from tokens/registry.ts. */
export function parseRegistryTypeScale(text) {
  const proseAndDisplay = new Set()
  const structureBlock = /export const structure\s*=\s*\{([\s\S]*?)\}\s*as const/.exec(text)
  if (structureBlock) {
    for (const m of structureBlock[1].matchAll(/"((?:prose|display)-[\w-]+)"\s*:/g)) {
      proseAndDisplay.add(`var(--${m[1]})`)
    }
  }
  const phoneKeys = new Set()
  const phoneBlock = /export const phoneTypeScale\s*=\s*\{([\s\S]*?)\}\s*as const/.exec(text)
  if (phoneBlock) {
    for (const m of phoneBlock[1].matchAll(/\b([a-zA-Z][\w]*)\s*:\s*"(\d+(?:\.\d+)?)px"/g)) {
      const key = m[1], px = Number(m[2])
      if (key !== 'target' && px >= 12) phoneKeys.add(key)
    }
  }
  return { proseAndDisplay, phoneKeys }
}

/** True when `raw` is a registry-backed `${phoneTypeScale.<key>}` (or local alias) font-size interpolation. */
function isPhoneScaleTemplate(raw, phoneKeys, aliases) {
  const m = /^\$\{\s*([a-zA-Z_$][\w$]*)\.([a-zA-Z][\w]*)\s*\}$/.exec(raw)
  return Boolean(m && aliases.has(m[1]) && phoneKeys.has(m[2]))
}

/** True when `raw` is a runtime-scaled clamp bounded on both sides by approved scale tokens (e.g. CallerHeading). */
function isBoundedRuntimeScale(raw, allowed) {
  const m = /^clamp\(\s*(var\(--[\w-]+\))\s*,\s*calc\(\s*(var\(--[\w-]+\))\s*\*\s*var\(--[\w-]+\)(?:\s*\/\s*\d+(?:\.\d+)?)?\s*\)\s*,\s*(var\(--[\w-]+\))\s*\)$/.exec(raw)
  return Boolean(m && allowed.has(m[1]) && allowed.has(m[2]) && allowed.has(m[3]))
}

export function scanTypeScaleText(file, text, { proseAndDisplay, phoneKeys }) {
  const shellTokens = new Set([
    'var(--ui-text)',
    'var(--ui-text-small)',
    'inherit',
    ...proseAndDisplay,
  ])
  const paneTokens = new Set([
    ...shellTokens,
    'var(--ap-text)',
    'var(--ap-small)',
    'var(--ap-meta)',
    'var(--ap-code-size)',
  ])
  const rel = file.replace(/^(?:apps\/web\/src|packages\/ui-shell\/src|apps\/ui\/src)\//, '')
  const inTerminalOs = rel.startsWith('terminal-os/')
  const phoneAliases = new Set(['phoneTypeScale'])
  for (const m of text.matchAll(/\b(?:const|let|var)\s+([a-zA-Z_$][\w$]*)\s*=\s*phoneTypeScale\b/g)) {
    phoneAliases.add(m[1])
  }
  const findings = []
  const lines = text.split('\n')
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    for (const match of line.matchAll(/font-size\s*:\s*((?:\$\{[^}]+\}|[^;}`'"])+)/gi)) {
      const raw = match[1].replace(/\s*!important\s*$/, '').trim()
      if (FORBIDDEN_SUB12_TOKENS.has(raw)) {
        findings.push({ file, line: i + 1, what: `forbidden sub-12px token ${raw} in font-size (use --ap-small / --ap-meta / --ui-text-small)` })
        continue
      }
      const allowed = inTerminalOs ? paneTokens : shellTokens
      if (allowed.has(raw) || isPhoneScaleTemplate(raw, phoneKeys, phoneAliases) || isBoundedRuntimeScale(raw, allowed)) continue
      const hint = !inTerminalOs && raw.startsWith('var(--ap-')
        ? 'agent-pane token --ap-* cannot be used outside terminal-os/; use var(--ui-text) or var(--ui-text-small)'
        : `outside approved type scale (expected ${inTerminalOs ? '--ui-text/--ui-text-small/--ap-text/--ap-small/--ap-meta/--ap-code-size/--prose-*/--display-*/phoneTypeScale' : '--ui-text/--ui-text-small/--prose-*/--display-*'})`
      findings.push({ file, line: i + 1, what: `font-size: ${raw} — ${hint}` })
    }
    // Reject static inline React fontSize literals ("12px", 10); accept computed zoom/scale products (e.g. `24 * scale`) by form.
    for (const match of line.matchAll(/\bfontSize\s*:\s*("[^"]*"|'[^']*'|\d+(?:\.\d+)?\b(?!\s*\*\s*[a-zA-Z_$]))/g)) {
      findings.push({ file, line: i + 1, what: `inline fontSize: ${match[1]} — use CSS classes on the approved type scale` })
    }
    // App launcher / desktop tile labels must never break mid-word (wrap only at spaces or ellipsize).
    if (/\.desktop-tile-caption\b|\.apps-launcher-grid\b/.test(line) && /(?:overflow-wrap\s*:\s*(?:break-word|anywhere)|word-break\s*:\s*(?:break-all|break-word))/i.test(line)) {
      findings.push({ file, line: i + 1, what: 'mid-word wrap rule on app tile label — use overflow-wrap: normal / word-break: normal so labels never break inside a word' })
    }
  }
  return findings
}

export default {
  name: 'ui-type-scale',
  ratchet: 'none',
  rule: 'row 1257/2626: all font-size declarations and React fontSize props must use the approved registry type scale (>= 12px floor, no sub-12px tokens, no --ap-* outside terminal-os/)',
  rootFix: 'use var(--ui-text), var(--ui-text-small), var(--prose-*), var(--display-*), or phoneTypeScale (and var(--ap-*) only inside terminal-os/)',
  scan(ctx) {
    const registryPath = ossPrefix(ctx) + 'packages/terminal-os-model/src/tokens/registry.ts'
    const registryText = ctx.read(registryPath)
    if (registryText === null) {
      return [{ file: registryPath, line: 1, what: `missing token registry ${registryPath} (ui-type-scale cannot silently skip)` }]
    }
    const scale = parseRegistryTypeScale(registryText)
    const findings = []
    let scanned = 0
    for (const { file, text } of uiStyleSources(ctx, SCOPE, SKIP)) {
      scanned++
      findings.push(...scanTypeScaleText(file, text, scale))
    }
    if (scanned === 0) {
      findings.push({ file: 'scripts/checks/ui-type-scale.mjs', line: 1, what: 'ui-type-scale scanned 0 UI source files (check scope/paths; a rule may never silently scan nothing)' })
    }
    return findings
  },
}
