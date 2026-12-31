import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-provider-name-list.mjs'

const KERNEL_FILE = 'apps/kernel/src/runtime/sample.rs'
const CLI_FILE = 'apps/cli/src/sample.ts'
const listed = (path, count) => `${JSON.stringify([{ path, count, why: 'existing provider list' }])}\n`
const planted = (r, expected) => {
  const result = r.run(check.name)
  assert.equal(result.status, 1, result.text)
  assert.match(result.text, expected)
  assert.ok(result.text.includes(`Root fix: ${check.rootFix}`), 'names the root fix')
  r.dispose()
}

test('production files without provider name lists pass', () => {
  const r = makeRepo({
    [KERNEL_FILE]: 'pub fn all() -> &\'static [&\'static str] { crate::provider::PROVIDER_IDS.as_slice() }\n',
    [CLI_FILE]: 'export const current = (providers: string[]) => providers.map(p => p.toLowerCase())\n',
  })
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('a new single-line list of three providers is red in Rust and TypeScript', () => {
  const r = makeRepo({ [KERNEL_FILE]: 'pub fn f() {}\n' })
  r.write(KERNEL_FILE, 'const PROVIDERS: &[&str] = &["claude", "codex", "opencode"];\n')
  planted(r, /runtime\/sample\.rs:1: lists 3 providers \(claude, codex, opencode\) as string literals/)

  const t = makeRepo({ [CLI_FILE]: 'export const ok = true\n' })
  t.write(CLI_FILE, 'export const ids = ["codex", "claude", "antigravity"]\n')
  planted(t, /cli\/src\/sample\.ts:1: lists 3 providers \(antigravity, claude, codex\) as string literals/)
})

test('a multi-line list of three providers is red', () => {
  const r = makeRepo({ [KERNEL_FILE]: 'pub fn f() {}\n' })
  r.write(KERNEL_FILE, [
    'const PROVIDERS: &[&str] = &[',
    '    "claude",',
    '    "codex",',
    '    "opencode",',
    '];',
    '',
  ].join('\n'))
  planted(r, /runtime\/sample\.rs:2: lists 3 providers \(claude, codex, opencode\) as string literals/)
})

test('two-name gates (matches!, includes, equality) are red', () => {
  const r1 = makeRepo({ [KERNEL_FILE]: 'pub fn f(_p: &str) -> bool { false }\n' })
  r1.write(KERNEL_FILE, 'pub fn f(p: &str) -> bool {\n    matches!(p, "codex" | "claude")\n}\n')
  planted(r1, /runtime\/sample\.rs:2: gates on 2 providers \(claude, codex\) by name/)

  const r2 = makeRepo({ [CLI_FILE]: 'export const f = () => false\n' })
  r2.write(CLI_FILE, 'export const f = (x: string) => ["codex", "claude"].includes(x)\n')
  planted(r2, /cli\/src\/sample\.ts:1: gates on 2 providers \(claude, codex\) by name/)

  const r3 = makeRepo({ [CLI_FILE]: 'export const f = () => false\n' })
  r3.write(CLI_FILE, 'export const f = (x: string) => x === "codex" || x === "claude"\n')
  planted(r3, /cli\/src\/sample\.ts:1: gates on 2 providers \(claude, codex\) by name/)

  const r4 = makeRepo({ [KERNEL_FILE]: 'pub fn f(_p: &str) -> bool { false }\n' })
  r4.write(KERNEL_FILE, 'pub fn f(p: &str) -> bool {\n    matches!(canonical_provider_family(p), Some("codex") | Some("claude"))\n}\n')
  planted(r4, /runtime\/sample\.rs:2: gates on 2 providers \(claude, codex\) by name/)

  const r5 = makeRepo({ [KERNEL_FILE]: 'pub fn f(_p: &str) -> bool { false }\n' })
  r5.write(KERNEL_FILE, 'pub fn f(p: &str) -> bool {\n    match p {\n        "claude-p" | "claude-headless" | "codex" => true,\n        _ => false,\n    }\n}\n')
  planted(r5, /runtime\/sample\.rs:3: gates on 2 providers \(claude, codex\) by name/)

  const r6 = makeRepo({ [CLI_FILE]: 'export const f = () => false\n' })
  r6.write(CLI_FILE, 'export const f = (x: string) => x === "claude-p" || x === "claude-headless" || x === "codex"\n')
  planted(r6, /cli\/src\/sample\.ts:1: gates on 2 providers \(claude, codex\) by name/)
})

test('UI packages are guarded by no-provider-name-list while static brand icon tables stay excluded', () => {
  const uiFile = 'packages/ui-shell/src/terminal-os/sample.tsx'
  const domainFile = 'packages/terminal-domain/src/sample.ts'
  const r1 = makeRepo({ [uiFile]: 'export const ok = true\n' })
  r1.write(uiFile, 'export const label = (p: string) => p === "claude" ? "Claude" : p === "codex" ? "Codex" : p === "opencode" ? "OpenCode" : "Other"\n')
  planted(r1, /ui-shell\/src\/terminal-os\/sample\.tsx:1: lists 3 providers \(claude, codex, opencode\)/)

  const r2 = makeRepo({ [domainFile]: 'export const ok = true\n' })
  r2.write(domainFile, 'export const hasMeters = (p: string) => p === "opencode" || p === "antigravity"\n')
  planted(r2, /terminal-domain\/src\/sample\.ts:1: gates on 2 providers \(antigravity, opencode\) by name/)

  const r3 = makeRepo({
    'packages/ui-shell/src/terminal-os/provider-icon-paths.ts': 'export const ICONS = ["claude", "codex", "opencode", "antigravity"]\n',
    'packages/ui-shell/src/ui/provider-mark-assets.ts': 'export const MARKS = ["claude", "codex", "opencode", "antigravity"]\n',
  })
  assert.equal(r3.run(check.name).status, 0)
  r3.dispose()
})

test('a launch variant pair of the same provider family is not flagged as a two-name gate', () => {
  const r = makeRepo({ [KERNEL_FILE]: 'pub fn f(p: &str) -> bool { matches!(p, "claude-p" | "claude-headless") }\n' })
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('excluded paths (table, adapters, tests, fixtures, docs) and comments pass', () => {
  const r = makeRepo({
    'apps/kernel/base/src/provider/descriptors.rs': 'const P: &[&str] = &["claude", "codex", "opencode", "antigravity"];\n',
    'apps/kernel/base/src/provider/registry.rs': 'const P: &[&str] = &["claude", "codex", "opencode", "antigravity"];\n',
    'apps/kernel/base/src/provider/codex.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
    'apps/kernel/base/src/provider/claude_runtime/events.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
    'apps/kernel/base/src/app/external_provider_session_discovery/codex.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
    'apps/cli/src/sample.test.ts': 'const ids = ["claude", "codex", "opencode"]\n',
    'apps/cli/src/sample.bun-test.ts': 'const ids = ["claude", "codex", "opencode"]\n',
    'apps/cli/src/sample.fixture.ts': 'const ids = ["claude", "codex", "opencode"]\n',
    'docs/PROVIDERS.md': '["claude", "codex", "opencode", "antigravity"]\n',
    [KERNEL_FILE]: [
      '// ["claude", "codex", "opencode", "antigravity"]',
      '#[cfg(test)]',
      'mod tests {',
      '    fn check(p: &str) -> bool { matches!(p, "codex" | "claude") }',
      '}',
      '',
    ].join('\n'),
    [CLI_FILE]: '// ["claude", "codex", "opencode"]\nexport const x = 1\n',
  })
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('ratchet allow list keeps existing count, fails on increase, and shrinks with --shrink', () => {
  const one = 'export const a = ["codex", "claude"].includes("codex")\n'
  const two = `${one}export const b = ["claude", "codex", "opencode"]\n`
  const r = makeRepo({
    [CLI_FILE]: one,
    'scripts/checks/no-provider-name-list.allow.json': listed(CLI_FILE, 1),
  })
  assert.equal(r.run(check.name).status, 0)

  r.write(CLI_FILE, two)
  const higher = r.run(check.name)
  assert.equal(higher.status, 1)
  assert.match(higher.text, /cli\/src\/sample\.ts:2: lists 3 providers/)

  r.write(CLI_FILE, 'export const clean = true\n')
  const stale = r.run(check.name)
  assert.equal(stale.status, 1)
  assert.match(stale.text, /stale entry/)
  assert.equal(r.run(check.name, { args: ['--shrink'] }).status, 0)
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('lower-half provider lists are red, test-support helpers pass, and non-test-support cfg features stay red', () => {
  const lower = 'apps/kernel/base/src/app/sample.rs'
  const r1 = makeRepo({ [lower]: 'pub fn ok() {}\n' })
  r1.write(lower, 'pub fn f(p: &str) -> bool { matches!(p, "codex" | "claude") }\n')
  planted(r1, /base\/src\/app\/sample\.rs:1: gates on 2 providers \(claude, codex\) by name/)

  const r2 = makeRepo({ [lower]: '#[cfg(any(test, feature = "test-support"))]\npub fn helper(p: &str) -> bool { matches!(p, "codex" | "claude") }\n' })
  assert.equal(r2.run(check.name).status, 0)
  r2.dispose()

  const r3 = makeRepo({ [lower]: 'pub fn ok() {}\n' })
  r3.write(lower, '#[cfg(any(test, feature = "native-display"))]\npub fn helper(p: &str) -> bool { matches!(p, "codex" | "claude") }\n')
  planted(r3, /base\/src\/app\/sample\.rs:2: gates on 2 providers \(claude, codex\) by name/)
})
