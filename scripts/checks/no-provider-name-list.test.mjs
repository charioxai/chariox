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

test('a launch variant pair of the same provider family is not flagged as a two-name gate', () => {
  const r = makeRepo({ [KERNEL_FILE]: 'pub fn f(p: &str) -> bool { matches!(p, "claude-p" | "claude-headless") }\n' })
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('excluded paths (table, adapters, tests, fixtures, docs) and comments pass', () => {
  const r = makeRepo({
    'apps/kernel/src/provider/descriptors.rs': 'const P: &[&str] = &["claude", "codex", "opencode", "antigravity"];\n',
    'apps/kernel/src/provider/registry.rs': 'const P: &[&str] = &["claude", "codex", "opencode", "antigravity"];\n',
    'apps/kernel/src/provider/codex.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
    'apps/kernel/src/provider/claude_runtime/events.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
    'apps/kernel/src/app/external_provider_session_discovery/codex.rs': 'const P: &[&str] = &["claude", "codex", "opencode"];\n',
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
