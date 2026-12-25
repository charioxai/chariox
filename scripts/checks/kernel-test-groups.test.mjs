// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const VALID_ROOT_CARGO = `
[workspace]
members = [
    "apps/kernel",
    "apps/kernel/base",
    "apps/kernel/state",
    "apps/kernel/device",
]
`

const VALID_KERNEL_CARGO = `
[package]
name = "chariox-kernel"

[features]
default = ["test-group-state", "test-group-runtime", "test-group-surface"]
test-group-state = []
test-group-runtime = []
test-group-surface = []
`

const VALID_LIB_RS = `
mod local;
mod runtime;
`

const VALID_LOCAL_RS = `
#[cfg(all(test, feature = "test-group-surface"))]
mod tests {
    #[test]
    fn surface_ok() {}
}
`

const VALID_RUNTIME_RS = `
mod state;

#[cfg(all(test, feature = "test-group-runtime"))]
mod tests {
    #[test]
    fn runtime_ok() {}
}
`

const VALID_STATE_RS = `
#[cfg(all(test, feature = "test-group-state"))]
mod tests {
    #[test]
    fn state_ok() {}
}

#[cfg(all(test, feature = "test-group-runtime"))]
mod provider_output_runtime_tests {
    #[test]
    fn output_runtime_ok() {}
}
`

const VALID_CI_YML = `
jobs:
  rust-kernel:
    strategy:
      matrix:
        include:
          - label: kernel state crate
            target: state
            shard: 0
            shards: 1
          - label: kernel library (state group)
            target: group-state
            shard: 0
            shards: 1
          - label: kernel library (runtime group 1/3)
            target: group-runtime
            shard: 0
            shards: 3
          - label: kernel library (runtime group 2/3)
            target: group-runtime
            shard: 1
            shards: 3
          - label: kernel library (runtime group 3/3)
            target: group-runtime
            shard: 2
            shards: 3
          - label: kernel library (surface group)
            target: group-surface
            shard: 0
            shards: 1
  rust:
    steps:
      - name: Test workspace packages and kernel integration
        run: >-
          python3 scripts/ci/run-rust-tests.py workspace
          --workspace-command cargo test --workspace --exclude chariox-kernel --exclude chariox-kernel-state --locked
`

const VALID_RUNNER = `
KERNEL_STATE = ["cargo", "test", "--locked", "-p", "chariox-kernel-state"]
GROUPS = ["test-group-state", "test-group-runtime", "test-group-surface"]
`

function validFiles(extra = {}) {
  return {
    'Cargo.toml': VALID_ROOT_CARGO,
    'apps/kernel/Cargo.toml': VALID_KERNEL_CARGO,
    'apps/kernel/src/lib.rs': VALID_LIB_RS,
    'apps/kernel/src/local.rs': VALID_LOCAL_RS,
    'apps/kernel/src/runtime/mod.rs': VALID_RUNTIME_RS,
    'apps/kernel/src/runtime/state.rs': VALID_STATE_RS,
    '.github/workflows/ci.yml': VALID_CI_YML,
    'scripts/ci/run-rust-tests.py': VALID_RUNNER,
    ...extra,
  }
}

test('kernel-test-groups passes when every test and CI target matches the group rule', () => {
  const r = makeRepo(validFiles())
  try {
    const res = r.run('kernel-test-groups')
    assert.equal(res.status, 0, res.text)
  } finally {
    r.dispose()
  }
})

test('kernel-test-groups fails when a unit test is un-gated, wrong-grouped, or double-grouped', () => {
  for (const [label, localRs, expected] of [
    ['un-gated test', '#[cfg(test)]\nmod tests { #[test] fn ungrouped() {} }\n', /0 test groups/],
    ['wrong group', '#[cfg(all(test, feature = "test-group-runtime"))]\nmod tests { #[test] fn wrong() {} }\n', /in test-group-runtime, expected test-group-surface/],
    ['double-grouped', '#[cfg(all(test, any(feature = "test-group-surface", feature = "test-group-runtime")))]\nmod tests { #[test] fn both() {} }\n', /in 2 test groups/],
  ]) {
    const r = makeRepo(validFiles({ 'apps/kernel/src/local.rs': localRs }))
    try {
      const res = r.run('kernel-test-groups')
      assert.equal(res.status, 1, `${label} should fail:\n${res.text}`)
      assert.match(res.text, expected, label)
    } finally {
      r.dispose()
    }
  }
})

test('kernel-test-groups fails when CI or runner forgets a test group or crate, or double-runs state', () => {
  const cases = [
    [
      'missing group-runtime in ci.yml',
      {
        '.github/workflows/ci.yml': VALID_CI_YML.replace(
          /          - label: kernel library \(runtime group [123]\/3\)\n            target: group-runtime\n            shard: [012]\n            shards: 3\n/g,
          '',
        ),
      },
      /missing target "group-runtime"/,
    ],
    [
      'missing one shard of group-runtime in ci.yml',
      {
        '.github/workflows/ci.yml': VALID_CI_YML.replace(
          '          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 1\n            shards: 3\n',
          '',
        ),
      },
      /missing shard 1\/3 for target "group-runtime"/,
    ],
    [
      'duplicate shard of group-runtime in ci.yml',
      {
        '.github/workflows/ci.yml': VALID_CI_YML.replace(
          '          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 1\n            shards: 3\n',
          '          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 0\n            shards: 3\n',
        ),
      },
      /duplicate rust-kernel matrix shard 0\/3 for target "group-runtime"/,
    ],
    [
      'negative shard of group-runtime in ci.yml',
      {
        '.github/workflows/ci.yml': VALID_CI_YML.replace(
          '          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: 1\n            shards: 3\n',
          '          - label: kernel library (runtime group 2/3)\n            target: group-runtime\n            shard: -1\n            shards: 3\n',
        ),
      },
      /invalid shard\/shards \(-1\/3\) for rust-kernel target "group-runtime"/,
    ],
    [
      'missing shard field in ci.yml',
      {
        '.github/workflows/ci.yml': VALID_CI_YML.replace(
          '          - label: kernel state crate\n            target: state\n            shard: 0\n            shards: 1\n',
          '          - label: kernel state crate\n            target: state\n',
        ),
      },
      /must declare explicit shard and shards/,
    ],
    [
      'missing state target in ci.yml',
      { '.github/workflows/ci.yml': VALID_CI_YML.replace('          - label: kernel state crate\n            target: state\n            shard: 0\n            shards: 1\n', '') },
      /missing target "state"/,
    ],
    [
      'state not excluded from workspace',
      { '.github/workflows/ci.yml': VALID_CI_YML.replace(' --exclude chariox-kernel-state', '') },
      /--exclude chariox-kernel-state/,
    ],
    [
      'device excluded from workspace without dedicated target',
      { '.github/workflows/ci.yml': VALID_CI_YML.replace('--exclude chariox-kernel-state', '--exclude chariox-kernel-state --exclude chariox-kernel-device') },
      /excludes chariox-kernel-device without a dedicated rust-kernel target/,
    ],
    [
      'group-surface missing from run-rust-tests.py',
      { 'scripts/ci/run-rust-tests.py': VALID_RUNNER.replace('"test-group-surface"', '"removed"') },
      /run-rust-tests\.py is missing Cargo feature "test-group-surface"/,
    ],
  ]

  for (const [label, overrides, expected] of cases) {
    const r = makeRepo(validFiles(overrides))
    try {
      const res = r.run('kernel-test-groups')
      assert.equal(res.status, 1, `${label} should fail:\n${res.text}`)
      assert.match(res.text, expected, label)
    } finally {
      r.dispose()
    }
  }
})
