// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Type-scale gate over packages/ui-shell/src/ (row 1257 / row 1600):
// enforces the approved Body / Secondary / Caption scale, blocks sub-12px tokens
// (--ap-chrome, --ap-chrome-small, --ap-kind), blocks --ap-* leaks outside terminal-os/,
// blocks raw px/calc/em/rem/inline fontSize strays outside bounded exceptions,
// and prevents mid-word breaks on app tile labels.
const SHELL_PREFIX = 'packages/ui-shell/src/'
const SCOPE = /^packages\/ui-shell\/src\/.*\.(?:ts|tsx|css)$/
const SKIP = /(?:\.test\.tsx?$|\.d\.ts$)/

const SHELL_TOKENS = new Set([
  'var(--ui-text)',
  'var(--ui-text-small)',
  'inherit',
])

const PANE_TOKENS = new Set([
  ...SHELL_TOKENS,
  'var(--ap-text)',
  'var(--ap-small)',
  'var(--ap-meta)',
  'var(--ap-code-size)',
])

const FORBIDDEN_SUB12_TOKENS = new Set([
  'var(--ap-chrome)',
  'var(--ap-chrome-small)',
  'var(--ap-kind)',
])

const BOUNDED_EXCEPTIONS = [
  { file: 'terminal-os/pane-styles.ts', values: new Set(['1.34em', '1.14em', '1.07em', '1em', '.87em', '.8em', '.86em']) },
  { file: 'styles/freeform/markdown.ts', values: new Set(['1.32em', '1.18em', '1.06em', '1em', '1.1em']) },
  { file: 'terminal-os/prototype-styles.ts', values: new Set(['max(var(--ui-text-small) * 1.8, var(--ui-text) * var(--caller-scale))']) },
  { file: 'terminal-os/lock-screen-styles.ts', values: new Set([
    'calc(var(--px) * 18)',
    'clamp(calc(var(--px) * 68), 20vw, calc(var(--px) * 86))',
    'calc(var(--px) * 19)',
    'calc(var(--px) * 28)',
    'calc(var(--px) * 32)',
    '${phoneTypeScale.title}',
  ]) },
  { file: 'terminal-os/phone-type-styles.ts', values: new Set(['${s.prompt}', '${s.caption}', '${s.title}', '${s.titleLarge}', 'calc(var(--px) * 28)']) },
  { file: 'styles/view-surfaces.ts', values: new Set(['1.75rem']) },
  { file: 'styles/freeform/part-004.ts', values: new Set(['calc(var(--px)*64)']) },
  { file: 'styles/freeform/part-005.ts', values: new Set(['calc(var(--px)*28)', 'calc(var(--px)*36)']) },
  { file: 'styles/mobile.ts', values: new Set(['clamp(2rem, 11vw, 2.5rem)']) },
]

function isBoundedException(rel, val) {
  return BOUNDED_EXCEPTIONS.some(e => e.file === rel && e.values.has(val))
}

export default {
  name: 'ui-type-scale',
  why: 'enforced with zero baseline',
  rule: 'UI type-scale gate (row 1257 / row 1600): font-size declarations in packages/ui-shell/src/ use the approved --ui-text/--ui-text-small (and --ap-* inside terminal-os/) tokens with no sub-12px tokens, no inline fontSize literals, and no mid-word breaks on app tile labels',
  rootFix: 'use var(--ui-text) / var(--ui-text-small) (or --ap-text/--ap-small/--ap-meta/--ap-code-size in terminal-os/) and remove inline fontSize literals',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!SCOPE.test(file) || SKIP.test(file)) continue
      const text = ctx.read(file)
      if (text === null) continue
      const rel = file.slice(SHELL_PREFIX.length)
      const inTerminalOs = rel.startsWith('terminal-os/')
      const lines = text.split('\n')
      for (let i = 0; i < lines.length; i++) {
        const line = lines[i]
        for (const match of line.matchAll(/font-size\s*:\s*((?:\$\{[^}]+\}|[^;}`'"])+)/gi)) {
          const raw = match[1].replace(/\s*!important\s*$/, '').trim()
          if (FORBIDDEN_SUB12_TOKENS.has(raw)) {
            findings.push({ file, line: i + 1, what: `forbidden sub-12px token ${raw} in font-size (use --ap-small / --ap-meta / --ui-text-small)` })
            continue
          }
          if (isBoundedException(rel, raw)) continue
          const allowed = inTerminalOs ? PANE_TOKENS : SHELL_TOKENS
          if (!allowed.has(raw)) {
            const hint = !inTerminalOs && raw.startsWith('var(--ap-')
              ? 'agent-pane token --ap-* cannot be used outside terminal-os/; use var(--ui-text) or var(--ui-text-small)'
              : `outside approved type scale (expected ${inTerminalOs ? '--ui-text/--ui-text-small/--ap-text/--ap-small/--ap-meta/--ap-code-size' : '--ui-text/--ui-text-small'})`
            findings.push({ file, line: i + 1, what: `font-size: ${raw} (${hint})` })
          }
        }
        if (!rel.endsWith('room-terminal-emulator-chunk.ts') && !rel.endsWith('screenshot/editor/text-input.tsx')) {
          for (const match of line.matchAll(/\bfontSize\s*:\s*("[^"]*"|'[^']*'|\d+(?:\.\d+)?)/g)) {
            findings.push({ file, line: i + 1, what: `inline fontSize: ${match[1]} (use CSS classes on the approved type scale)` })
          }
        }
        if (/\.desktop-tile-caption\b|\.apps-launcher-grid\b/.test(line) && /(?:overflow-wrap\s*:\s*(?:break-word|anywhere)|word-break\s*:\s*(?:break-all|break-word))/i.test(line)) {
          findings.push({ file, line: i + 1, what: 'mid-word wrap rule on app tile label (use overflow-wrap: normal / word-break: normal)' })
        }
      }
    }
    return findings
  },
}
