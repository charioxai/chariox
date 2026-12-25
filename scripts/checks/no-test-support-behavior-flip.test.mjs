import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-test-support-behavior-flip.mjs'

const cleanTree = () => ({
  'apps/kernel/base/src/sample.rs': `pub fn timeout_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return 50;
    }
    15_000
}
`,
  'apps/kernel/device/src/sample.rs': `pub fn grace_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if chariox_kernel_base::is_test_harness() {
        return 400;
    }
    15_000
}
`,
  'apps/kernel/src/main.rs': `#[cfg(not(any(test, feature = "test-support")))]
fn top_crate_only() {}
`,
})

test('runtime is_test_harness() dispatch in split kernel crates passes', () => {
  const r = makeRepo(cleanTree())
  const result = r.run(check.name)
  assert.equal(result.status, 0, result.text)
  r.dispose()
})

test('not(any(test, feature = "test-support")) in base or device is red', () => {
  for (const file of [
    'apps/kernel/base/src/bad.rs',
    'apps/kernel/device/src/bad.rs',
  ]) {
    const r = makeRepo(cleanTree())
    r.write(file, `#[cfg(not(any(test, feature = "test-support")))]\nconst LIMIT: u64 = 180;\n`)
    const result = r.run(check.name)
    assert.equal(result.status, 1, file)
    assert.match(result.text, /gates code on not\(any\(test, feature = "test-support"\)\)/, file)
    assert.match(result.text, /is_test_harness\(\)/, file)
    r.dispose()
  }
})

test('cfg!(any(test, feature = "test-support")) in base or device is red', () => {
  for (const [label, code] of [
    ['positive cfg!', 'pub fn poll() -> u64 { if cfg!(any(test, feature = "test-support")) { 1 } else { 2000 } }\n'],
    ['negated cfg!', 'pub fn enabled() -> bool { !cfg!(any(test, feature = "test-support")) }\n'],
  ]) {
    const r = makeRepo(cleanTree())
    r.write('apps/kernel/base/src/bad_cfg.rs', code)
    const result = r.run(check.name)
    assert.equal(result.status, 1, label)
    assert.match(result.text, /branches at compile time on cfg!\(any\(test, feature = "test-support"\)\)/, label)
    r.dispose()
  }
})
