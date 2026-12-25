// The Cargo feature "test-support" may add test hooks, never change what the started kernel binary does during
// cargo test (Cargo unifies [dev-dependencies] features into CARGO_BIN_EXE_chariox-kernel). Any behavioral
// difference between unit tests and the started kernel must be decided at runtime via is_test_harness().

const SPLIT_KERNEL_LIB = /^apps\/kernel\/[^/]+\/src\/.*\.rs$/
const NOT_TEST_SUPPORT = /\bnot\s*\(\s*any\s*\(\s*test\s*,\s*feature\s*=\s*"test-support"\s*\)\s*\)/
const CFG_MACRO_TEST_SUPPORT = /\bcfg!\s*\(\s*(?:not\s*\(\s*)?any\s*\(\s*test\s*,\s*feature\s*=\s*"test-support"\s*\)/

function stripLineComment(line) {
  return line.replace(/^\s*\/\/.*$/, '')
}

export default {
  name: 'no-test-support-behavior-flip',
  why: 'Cargo unifies [dev-dependencies] feature "test-support" into CARGO_BIN_EXE_chariox-kernel during cargo test; compile-time gates would flip the started kernel onto test-only paths',
  rule: 'The Cargo feature "test-support" may add test hooks, never change what the started kernel binary does',
  rootFix: 'keep test-only code behind #[cfg(any(test, feature = "test-support"))] and decide runtime behavior with is_test_harness() (replace dual-value constants with small functions beside their use)',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!SPLIT_KERNEL_LIB.test(file)) continue
      const text = ctx.read(file)
      if (!text || !text.includes('test-support')) continue
      const lines = text.split('\n')
      for (let i = 0; i < lines.length; i++) {
        const clean = stripLineComment(lines[i])
        if (!clean) continue
        if (NOT_TEST_SUPPORT.test(clean)) {
          findings.push({
            file,
            line: i + 1,
            what: 'gates code on not(any(test, feature = "test-support")) in a split kernel library crate',
          })
        } else if (CFG_MACRO_TEST_SUPPORT.test(clean)) {
          findings.push({
            file,
            line: i + 1,
            what: 'branches at compile time on cfg!(any(test, feature = "test-support")) in a split kernel library crate',
          })
        }
      }
    }
    return findings
  },
}
