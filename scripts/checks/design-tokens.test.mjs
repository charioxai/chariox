// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './design-tokens.mjs'

const registry = [
  'export const tokens = [',
  '  global("accent", "colour", "#75513c", "The accent"),',
  '  global("ui-text", "length", "13px", "Text size"),',
  '  service("panes", "pane-keyword", "colour", "#75513c", "Keyword colour"),',
  ']',
  'export const layers = { "z-menu": 40 }',
  'export const structure = { "px": "1px", "font-mono": "monospace", "cursor-grab": "grab" }',
  '',
].join('\n')
const files = () => ({
  'oss-ui/packages/terminal-os-model/src/tokens/registry.ts': registry,
  'apps/web/src/terminal-os/dock-styles.ts': 'export const dockStyles = `.dock { color: var(--accent); font-size: var(--ui-text); }`\n',
})
const planted = (r, label) => {
  const result = r.run(check.name)
  assert.equal(result.status, 1, label)
  assert.ok(result.text.includes(`Root fix: ${check.rootFix}`), `${label}: names the root fix`)
  return result.text
}

test('style code that reads only registry tokens passes', () => {
  const r = makeRepo(files())
  r.write('apps/web/src/terminal-os/menu-styles.ts', 'export const s = `.menu { z-index: var(--z-menu); color: var(--pane-keyword); width: calc(var(--px) * 20); font-family: var(--font-mono); cursor: var(--cursor-grab); } @media (max-width: 700px) { .menu { width: auto; } } @container (max-width: 520px) { .menu { width: auto; } }`\n')
  r.write('apps/web/src/terminal-os/menu.tsx', 'export const Menu = ({ x }: { x: number }) => <div style={{ left: `${x}px`, top: x }} />\n')
  r.write('apps/web/src/terminal-os/mirror.ts', 'export type Mirror = { cursor: number; x: string }\nexport const at = { cursor: 0 }\n')
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('var() inside @media or @container size queries is red', () => {
  for (const [label, line] of [
    ['@container size query', '@container (max-width: calc(var(--px) * 700)) { .a { width: auto; } }'],
    ['named @container size query', '@container secondary-views (min-width: calc(var(--px) * 520)) { .a { width: auto; } }'],
    ['@media size query', '@media (max-width: calc(var(--px) * 700)) { .a { width: auto; } }'],
  ]) {
    const r = makeRepo(files())
    r.write('apps/web/src/terminal-os/a-styles.ts', `export const a = \`\n${line}\n\`\n`)
    assert.match(planted(r, label), /var\(\) is invalid inside @media\/@container size queries/, label)
    r.dispose()
  }
})

test('each design literal in style code is red, with file and line', () => {
  for (const [label, line, what] of [
    ['hex colour', '.a { color: #123456; }', /a-styles\.ts:2: a colour literal \(#123456\)/],
    ['rgb colour', '.a { background: rgb(1 2 3 / 50%); }', /a-styles\.ts:2: a colour literal \(rgb\(/],
    ['px size', '.a { font-size: 13px; }', /a-styles\.ts:2: a px length literal \(13px\)/],
    ['font family', '.a { font-family: "Inter", sans-serif; }', /a-styles\.ts:2: a font-family literal/],
    ['cursor', '.a { cursor: pointer; }', /a-styles\.ts:2: a cursor literal \(pointer\)/],
    ['shadow', '.a { box-shadow: 0 1px 2px var(--accent); }', /a-styles\.ts:2: a box-shadow literal/],
    ['duration', '.a { transition: opacity 120ms ease; }', /a-styles\.ts:2: a duration literal \(120ms\)/],
    ['z-index', '.a { z-index: 5; }', /a-styles\.ts:2: a z-index literal \(5\)/],
    ['unknown variable', '.a { color: var(--not-a-token); }', /a-styles\.ts:2: var\(--not-a-token\) is not a registry token/],
  ]) {
    const r = makeRepo(files())
    r.write('apps/web/src/terminal-os/a-styles.ts', `export const a = \`\n${line}\n\`\n`)
    assert.match(planted(r, label), what, label)
    r.dispose()
  }
})

test('a design literal in a style={{}} is red, a computed position is not', () => {
  const r = makeRepo(files())
  r.write('apps/web/src/terminal-os/row.tsx', 'export const Row = ({ x }: { x: number }) => <div style={{ left: x, fontSize: "12px" }} />\n')
  assert.match(planted(r, 'inline'), /row\.tsx:1: a px length literal \(12px\) in style=\{\{\}\}/)
  r.dispose()
})

test('the registry, tests and comments do not count', () => {
  const r = makeRepo(files())
  r.write('apps/web/src/terminal-os/a-styles.test.ts', 'const css = ".a { color: #123456; }"\n')
  r.write('apps/web/src/terminal-os/b-styles.ts', '// was #123456 and 13px before the tokens\nexport const b = `.b { color: var(--accent); }`\n')
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('refuses retired allowlist and catches literals in OSS packages/ui-shell/src', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'packages/ui-shell/src/terminal-os/ok-styles.ts': 'export const ok = `.ok { color: var(--accent); }`\n',
  })
  try {
    assert.equal(r.run(check.name).status, 0, 'clean OSS shell passes')
    r.write('packages/ui-shell/src/terminal-os/ok-styles.ts', 'export const ok = `.ok { color: #111111; }`\n')
    assert.match(planted(r, 'OSS colour literal'), /packages\/ui-shell\/src\/terminal-os\/ok-styles\.ts:1:/)
    r.write('packages/ui-shell/src/terminal-os/ok-styles.ts', 'export const ok = `.ok { color: var(--accent); }`\n')
    r.write('scripts/checks/design-tokens.allow.json', '[]\n')
    const retired = r.run(check.name)
    assert.equal(retired.status, 1)
    assert.match(retired.text, /allowlist retired/)
  } finally { r.dispose() }
})

test('pinned shell styles are checked even when ignored by Git', () => {
  const file = 'oss-ui/packages/ui-shell/src/terminal-os/old-styles.ts'
  const r = makeRepo({
    ...files(),
    'oss-ui/packages/ui-shell/package.json': '{}',
    '.gitignore': '/oss-ui/packages/ui-shell/src/\n',
  })
  try {
    r.write(file, 'export const a = `.a { color: var(--accent); }`')
    assert.equal(r.run(check.name).status, 0)
    r.write(file, 'export const a = `.a { color: #111111; width: 9px; }`')
    assert.match(planted(r, 'pinned shell literal'), /old-styles\.ts/)
  } finally { r.dispose() }
})

test('unbuilt Cloud copies excluded in apps/web/tsconfig.json are skipped while installed oss-ui pieces stay checked', () => {
  const moved = 'oss-ui/packages/ui-shell/src/terminal-os/old-styles.ts'
  const r = makeRepo({
    ...files(),
    'oss-ui/packages/ui-shell/package.json': '{}',
    'apps/web/tsconfig.json': JSON.stringify({ exclude: ['src/terminal-os/old-styles.ts'] }) + '\n',
    'apps/web/src/terminal-os/old-styles.ts': 'export const a = `.a { color: #111111; }`\n',
    '.gitignore': '/oss-ui/packages/ui-shell/src/\n',
  })
  try {
    r.write(moved, 'export const a = `.a { color: var(--accent); }`\n')
    assert.equal(r.run(check.name).status, 0, 'excluded Cloud copy is skipped when installed oss-ui is clean')
    r.write(moved, 'export const a = `.a { color: #222222; }`\n')
    assert.match(planted(r, 'installed oss-ui breach fails'), /old-styles\.ts/)
  } finally { r.dispose() }
})

test('measured prompt growth and phone notice insets are layout inputs, other names still need a token', () => {
  const r = makeRepo(files())
  const path = 'apps/web/src/terminal-os/phone-shell-styles.ts'
  const css = 'export const css = `.notice { bottom: var(--prompt-grown); left: var(--reload-notice-left); right: var(--reload-notice-right); }`'
  r.write(path, css)
  assert.equal(r.run(check.name).status, 0)
  r.write(path, css.replace('--reload-notice-left', '--reload-notice-width'))
  assert.match(planted(r, 'unknown notice value'), /--reload-notice-width/)
  r.dispose()
})

test('TypeScript boxShadow/fontFamily fields outside style={{}} and @font-face descriptors are not false positives, while CSS and style={{}} literals still fail', () => {
  const r = makeRepo(files())
  try {
    r.write('apps/web/src/screenshot/meta.ts', [
      'export type Paint = { boxShadow: string; fontFamily: string }',
      'export const read = (fn: (k: string) => string) => ({ boxShadow: fn("box-shadow"), fontFamily: fn("font-family") })',
      'export const face = `@font-face { font-family: "Bitstream Vera Sans"; src: url("/f.ttf"); }`',
      '',
    ].join('\n'))
    assert.equal(r.run(check.name).status, 0, 'TS type/object keys and @font-face descriptors pass')

    r.write('apps/web/src/terminal-os/bad.tsx', [
      'export const s = `.a { font-family: "Bitstream Vera Sans"; box-shadow: 0 2px 4px #000; }`',
      'export const C = () => <div style={{ boxShadow: "0 2px 4px #000", fontFamily: "monospace" }} />',
      '',
    ].join('\n'))
    const text = planted(r, 'real CSS and React style={{}} literals still fail')
    assert.match(text, /a font-family literal/)
    assert.match(text, /a box-shadow literal/)
    assert.match(text, /a box-shadow literal in style=\{\{\}\}/)
    assert.match(text, /a font-family literal in style=\{\{\}\}/)
  } finally { r.dispose() }
})

test('JS-measured runtime CSS properties and IntersectionObserver rootMargin pass while unknown vars and CSS px still fail', () => {
  const r = makeRepo(files())
  try {
    r.write('apps/web/src/terminal-os/runtime.tsx', [
      'export const css = `.a { background: conic-gradient(var(--accent) var(--context-used, 0%), transparent 0); grid-template-rows: repeat(var(--rows), 1fr); grid-auto-columns: var(--canvas-column-width, 100%); flex: var(--view-size, 1) 1 0; bottom: var(--terminal-keyboard, 0px); width: var(--mirror-frame-width); height: var(--mirror-frame-height); mask: var(--provider-mark-url); text-indent: calc(var(--i, 0) * 1ch); grid-template-rows: repeat(var(--canvas-rows, 1), 1fr); }`',
      'export const obs = new IntersectionObserver(() => {}, { root: null, rootMargin: "240px 0px" })',
      '',
    ].join('\n'))
    assert.equal(r.run(check.name).status, 0, 'verified JS runtime vars and IntersectionObserver rootMargin pass')

    r.write('apps/web/src/terminal-os/runtime-bad.ts', 'export const css = `.a { width: var(--made-up-var); margin: 240px 0px; }`\n')
    const text = planted(r, 'unknown var and real CSS px still fail')
    assert.match(text, /--made-up-var/)
    assert.match(text, /240px/)
  } finally { r.dispose() }
})

test('z-index accepts only a bare layer token or keyword; calc() arithmetic or non-layer tokens fail', () => {
  const r = makeRepo(files())
  try {
    r.write('apps/web/src/terminal-os/layers-ok.ts', 'export const ok = `.a { z-index: var(--z-menu); } .b { z-index: auto; } .c { z-index: var(--z-menu) !important; }`\n')
    assert.equal(r.run(check.name).status, 0, 'bare layer token and auto pass')

    for (const [label, css] of [
      ['calc multiply', '.a { z-index: calc(var(--z-menu) * 2); }'],
      ['calc offset', '.a { z-index: calc(var(--z-menu) + 10); }'],
      ['non-layer var', '.a { z-index: var(--accent); }'],
      ['inline calc in style={{}}', 'export const C = () => <div style={{ zIndex: "calc(var(--z-menu) + 1)" }} />'],
    ]) {
      const r2 = makeRepo(files())
      try {
        r2.write('apps/web/src/terminal-os/layers-bad.tsx', css.startsWith('export ') ? css + '\n' : `export const bad = \`${css}\`\n`)
        const text = planted(r2, label)
        assert.match(text, /z-index/, label)
      } finally { r2.dispose() }
    }
  } finally { r.dispose() }
})

test('registry runtimeProperties are allowed when both written and read, and fail if unused or unwritten', () => {
  const regWithRuntime = registry + 'export const runtimeProperties = ["dock-w", "orphan-read", "orphan-write"] as const\n'
  const r = makeRepo({
    'oss-ui/packages/terminal-os-model/src/tokens/registry.ts': regWithRuntime,
    'apps/web/src/terminal-os/dock-styles.ts': [
      'export const dockStyles = `.shell { --dock-w: var(--ui-text); --orphan-write: var(--ui-text); } .dock { width: var(--dock-w); height: var(--orphan-read); }`',
      '',
    ].join('\n'),
  })
  try {
    const text = planted(r, 'runtimeProperties missing set or read fails')
    assert.match(text, /--orphan-read.*never set/, 'unread-only runtime property fails')
    assert.match(text, /--orphan-write.*never read/, 'unwritten-only runtime property fails')
    assert.doesNotMatch(text, /--dock-w/, 'both-set-and-read runtime property passes')
  } finally { r.dispose() }
})

test('fails loudly when 0 UI style files are scanned or token registry is missing', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'README.md': 'empty\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /scanned 0 UI style files/)
  } finally { r.dispose() }
})
