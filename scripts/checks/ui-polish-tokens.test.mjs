// SPDX-License-Identifier: AGPL-3.0-only
// Unit tests for scripts/checks/ui-polish-tokens.mjs (UI polish token checks).
import assert from 'node:assert/strict'
import { test } from 'node:test'
import check, { contrastRatio } from './ui-polish-tokens.mjs'

const OK_REGISTRY = 'global("ui-text", "length", "14px"),\nglobal("ui-text-small", "length", "12px"),'
const OK_THEMES = '{ id: "ok", base: "light", tokens: { global: { "ink": "#18181b", "muted": "#52525b", "paper": "#fafafa", "panel": "#ffffff", "desktop": "#fafafa", "surface-selected": "#e4e4e7", "line": "#c4c4cc", "accent": "#1d4ed8", "action-fill": "#18181b", "action-label": "#ffffff" } } }'
const OK_STYLE = 'export const ok = `.ok { color: var(--ink); }`\n'

const scanRaw = files => check.scan({
  files: Object.keys(files),
  read: p => files[p] ?? null,
})

const scan = files => {
  const isCloud = Object.keys(files).some(f => f.startsWith('oss-ui/') || f.startsWith('apps/web/'))
  const prefix = isCloud ? 'oss-ui/' : ''
  const regPath = prefix + 'packages/terminal-os-model/src/tokens/registry.ts'
  const themesPath = prefix + 'packages/terminal-os-model/src/themes/built-in.ts'
  const stylePath = prefix + 'packages/ui-shell/src/terminal-os/stub-styles.ts'
  const hasStyle = Object.keys(files).some(f => /terminal-os\/.*styles\.ts$/.test(f))
  const merged = {
    ...(regPath in files ? {} : { [regPath]: OK_REGISTRY }),
    ...(themesPath in files ? {} : { [themesPath]: OK_THEMES }),
    ...(hasStyle ? {} : { [stylePath]: OK_STYLE }),
    ...files,
  }
  return scanRaw(merged)
}

test('fails loudly when 0 shell style files or missing registry/themes are scanned', () => {
  const found = scanRaw({ 'README.md': 'empty\n' })
  assert.ok(found.some(f => f.what.includes('scanned 0 shell style files')))
  assert.ok(found.some(f => f.what.includes('missing token registry')))
  assert.ok(found.some(f => f.what.includes('missing built-in themes')))
})

test('contrastRatio matches WCAG 2.1 reference values', () => {
  assert.ok(Math.abs(contrastRatio('#000000', '#ffffff') - 21) < 0.01)
  assert.ok(Math.abs(contrastRatio('#25211f', '#f8f7ef') - 14.85) < 0.05)
})

test('flags sub-minimum font/row/icon tokens in registry.ts', () => {
  const found = scan({
    'oss-ui/packages/terminal-os-model/src/tokens/registry.ts': [
      'global("ui-text", "length", "13px"),',
      'global("ui-text-small", "length", "11px"),',
      'global("density-row", "length", "29px"),',
      'global("density-row-compact", "length", "26px"),',
      'global("nav-compact-icon-size", "length", "13px"),',
    ].join('\n'),
  })
  assert.equal(found.length, 5)
})

test('accepts compliant registry.ts tokens', () => {
  const found = scan({
    'oss-ui/packages/terminal-os-model/src/tokens/registry.ts': [
      'global("ui-text", "length", "14px"),',
      'global("ui-text-small", "length", "12px"),',
      'global("density-row", "length", "32px"),',
      'global("density-row-compact", "length", "30px"),',
      'global("nav-compact-icon-size", "length", "15px"),',
    ].join('\n'),
  })
  assert.equal(found.length, 0)
})

test('flags low-contrast theme pairs and accepts WCAG AA + visible border pairs', () => {
  const bad = scan({
    'oss-ui/packages/terminal-os-model/src/themes/built-in.ts': `
      { id: "bad", base: "light", tokens: { global: { "ink": "#222222", "muted": "#999999", "paper": "#ffffff", "panel": "#ffffff", "desktop": "#ffffff", "surface-selected": "#eeeeee", "line": "#eeeeee", "accent": "#7777ff", "action-fill": "#222222", "action-label": "#ffffff" } } }
    `,
  })
  assert.ok(bad.some(f => f.what.includes('muted text')))
  assert.ok(bad.some(f => f.what.includes('control border')))
  assert.ok(bad.some(f => f.what.includes('accent text')))

  const good = scan({
    'oss-ui/packages/terminal-os-model/src/themes/built-in.ts': `
      { id: "good", base: "light", tokens: { global: { "ink": "#18181b", "muted": "#52525b", "paper": "#fafafa", "panel": "#ffffff", "desktop": "#fafafa", "surface-selected": "#e4e4e7", "line": "#c4c4cc", "accent": "#1d4ed8", "action-fill": "#18181b", "action-label": "#ffffff" } } }
    `,
  })
  assert.equal(good.length, 0)
})

test('flags font-weight flattening, tiny chevrons, and muted menu choices in shell styles', () => {
  const found = scan({
    'apps/web/src/terminal-os/prototype-styles.ts': [
      '.shell :where(:not(.agent-terminal)) { font-weight: 400 !important; }',
      '.terminal-os .workflow-settings-button > .icon { width: 12px; height: 12px; }',
      '.terminal-os .agent-option-choice { color: var(--muted); }',
    ].join('\n'),
  })
  assert.equal(found.length, 3)
})

test('the prepared shell and hosted styles both participate in typography checks', () => {
  const hosted = 'apps/web/src/terminal-os/host-styles.ts'
  const moved = 'oss-ui/packages/ui-shell/src/terminal-os/prototype-styles.ts'
  const style = '.shell :where(:not(.agent-terminal)) { font-weight: 400 !important; }'
  const findings = scan({ [hosted]: style, [moved]: style })
  assert.equal(findings.length, 2)
})

test('unbuilt Cloud copies excluded in apps/web/tsconfig.json are skipped when scanning ui-shell styles', () => {
  const excludedCopy = 'apps/web/src/terminal-os/prototype-styles.ts'
  const moved = 'oss-ui/packages/ui-shell/src/terminal-os/prototype-styles.ts'
  const style = '.shell :where(:not(.agent-terminal)) { font-weight: 400 !important; }'
  const findings = scan({
    'apps/web/tsconfig.json': JSON.stringify({ exclude: ['src/terminal-os/prototype-styles.ts'] }),
    [excludedCopy]: style,
    [moved]: style,
  })
  assert.equal(findings.length, 1)
})

test('flags raw sub-12px font-size in pane-styles.ts too (no file exemption)', () => {
  const found = scan({
    'oss-ui/packages/ui-shell/src/terminal-os/pane-styles.ts': '.ap-badge { font-size: 10px; }\n',
  })
  assert.equal(found.length, 1)
  assert.match(found[0].what, /below 12px minimum/)
})
