import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './no-test-support-in-release.mjs'

const cleanTree = () => ({
  'apps/kernel/base/Cargo.toml': `[package]
name = "chariox-kernel-base"
version = "0.1.0"

[features]
test-support = ["tokio/test-util"]

[dependencies]
tokio = "1"
`,
  'apps/kernel/Cargo.toml': `[package]
name = "chariox-kernel"
version = "0.1.0"

[features]
native-display = ["chariox-kernel-display/native-display"]

[dependencies]
chariox-kernel-base = { path = "base" }

[dev-dependencies]
chariox-kernel-base = { path = "base", features = ["test-support"] }
`,
  '.github/workflows/release-bundle.yml': `jobs:
  build:
    steps:
      - run: cargo build --release --locked --features chariox-kernel/native-display -p chariox-kernel
`,
  'docker/publication/Dockerfile': `RUN cargo build --locked --manifest-path apps/kernel/Cargo.toml --release --bin chariox-kernel
`,
  'scripts/clippy-changed-lines-gate.mjs': `const args = ["clippy", "--workspace", "--all-targets", "--all-features"]\n`,
})

test('test-support enabled only in [dev-dependencies] and clean release lines pass', () => {
  const r = makeRepo(cleanTree())
  const result = r.run(check.name)
  assert.equal(result.status, 0, result.text)
  r.dispose()
})

test('test-support in [features] default or another non-test feature is red', () => {
  for (const [label, features] of [
    ['default', 'default = ["test-support"]\ntest-support = []'],
    ['qualified default', 'default = ["chariox-kernel-base/test-support"]'],
    ['non-test feature', 'extra = ["chariox-kernel-base/test-support"]'],
  ]) {
    const r = makeRepo(cleanTree())
    r.write('apps/kernel/base/Cargo.toml', `[package]\nname = "chariox-kernel-base"\n[features]\n${features}\n`)
    const result = r.run(check.name)
    assert.equal(result.status, 1, label)
    assert.match(result.text, /apps\/kernel\/base\/Cargo\.toml:\d+: enables Cargo feature "test-support"/, label)
    r.dispose()
  }
})

test('test-support in normal, build, target, or workspace dependencies is red', () => {
  for (const [label, manifest] of [
    ['[dependencies] inline', '[dependencies]\nchariox-kernel-base = { path = "base", features = ["test-support"] }\n'],
    ['[dependencies] multiline', '[dependencies.chariox-kernel-base]\npath = "base"\nfeatures = [\n  "test-support",\n]\n'],
    ['[build-dependencies]', '[build-dependencies]\nchariox-kernel-base = { path = "base", features = ["test-support"] }\n'],
    ['[target.unix.dependencies]', '[target.\'cfg(unix)\'.dependencies]\nchariox-kernel-base = { path = "base", features = ["test-support"] }\n'],
    ['[workspace.dependencies]', '[workspace.dependencies]\nchariox-kernel-base = { path = "apps/kernel/base", features = ["test-support"] }\n'],
  ]) {
    const r = makeRepo(cleanTree())
    r.write('apps/kernel/Cargo.toml', `[package]\nname = "chariox-kernel"\n${manifest}`)
    const result = r.run(check.name)
    assert.equal(result.status, 1, label)
    assert.match(result.text, /apps\/kernel\/Cargo\.toml:\d+: enables Cargo feature "test-support" in \[/, label)
    r.dispose()
  }
})

test('test-support or --all-features on a release build line is red', () => {
  const cases = [
    ['workflow --features', '.github/workflows/release-bundle.yml', '      - run: cargo build --release -p chariox-kernel --features chariox-kernel-base/test-support\n', /release cargo command enables Cargo feature "test-support"/],
    ['workflow matrix variable', '.github/workflows/release-bundle.yml', '    kernel_features: --features chariox-kernel-base/test-support\n', /release build configuration enables Cargo feature "test-support"/],
    ['workflow --all-features', '.github/workflows/release-bundle.yml', '      - run: cargo build --release --all-features -p chariox-kernel-base\n', /release cargo command passes --all-features/],
    ['dockerfile backslash line', 'docker/publication/Dockerfile', 'RUN cargo build \\\n  --release \\\n  --features chariox-kernel-base/test-support\n', /release cargo command enables Cargo feature "test-support"/],
    ['script multi-line array', 'scripts/build-managed-kernel-release.mjs', 'const args = [\n  "cargo",\n  "build",\n  "--release",\n  "--features",\n  "chariox-kernel-base/test-support",\n]\n', /release cargo command enables Cargo feature "test-support"/],
    ['script --profile=release', 'scripts/check-kernel-nontest.sh', 'cargo check --profile=release --all-features -p chariox-kernel\n', /release cargo command passes --all-features/],
  ]
  for (const [label, file, content, expected] of cases) {
    const r = makeRepo(cleanTree())
    r.write(file, content)
    const result = r.run(check.name)
    assert.equal(result.status, 1, label)
    assert.match(result.text, expected, label)
    r.dispose()
  }
})
